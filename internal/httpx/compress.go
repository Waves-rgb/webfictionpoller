package httpx

import (
	"io"
	"net/http"
	"strconv"
	"strings"

	"github.com/andybalholm/brotli"
	"github.com/klauspost/compress/gzip"
)

// Compression tuning modelled on atsu.moe: brotli level 5 gets most of the
// win at interactive speeds, and gzip level 4 serves legacy clients.
const (
	brotliLevel = 5
	gzipLevel   = 4

	// minCompressSize is the smallest body worth encoding; below it the
	// framing overhead beats the savings, so the bytes go out as identity.
	minCompressSize = 1024
)

// Compress wraps next with response compression negotiated from the
// request's Accept-Encoding header: brotli is preferred, gzip is the
// fallback, and everything else gets identity. Only textual content types
// are compressed. Bodies are buffered up to minCompressSize bytes before
// committing: smaller bodies, bodiless statuses (204/304), already-encoded
// responses, early flushes, and Range requests all pass through untouched.
// Compressible responses carry "Vary: Accept-Encoding" even when identity
// is chosen, so shared caches never serve the wrong variant.
func Compress(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		// A response already committed before this middleware ran (an error
		// handler further out, e.g. chi's WrapResponseWriter) can no longer
		// have its headers changed.
		if committed, ok := w.(interface{ Written() bool }); ok && committed.Written() {
			next.ServeHTTP(w, r)
			return
		}
		encoding := preferredEncoding(r.Header.Get("Accept-Encoding"))
		// Range requests slice the raw body, so compressing them would
		// corrupt the slice (http.ServeContent paths).
		if r.Header.Get("Range") != "" {
			encoding = ""
		}
		cw := &compressWriter{w: w, encoding: encoding}
		defer cw.close()
		next.ServeHTTP(cw, r)
	})
}

type compressState int

const (
	stateBuffer   compressState = iota // holding bytes while deciding
	stateCompress                      // encoding and streaming
	statePass                          // identity passthrough
)

// compressWriter decides lazily whether a response is worth compressing:
// the first minCompressSize bytes are buffered (along with a deferred
// WriteHeader) until either the threshold is crossed and an encoder is
// created, or the handler finishes and the small body ships as identity.
type compressWriter struct {
	w         http.ResponseWriter
	encoding  string // negotiated encoding: "br", "gzip" or "" for identity
	state     compressState
	decided   bool
	headerSet bool
	status    int // status recorded from WriteHeader; 0 means not called
	buf       []byte
	enc       flushCloser
}

// flushCloser is the encoder shape shared by brotli and gzip writers.
type flushCloser interface {
	io.Writer
	Flush() error
	Close() error
}

func (c *compressWriter) Header() http.Header { return c.w.Header() }

func (c *compressWriter) WriteHeader(code int) {
	if c.state == statePass {
		c.w.WriteHeader(code)
		return
	}
	if code == http.StatusNoContent || code == http.StatusNotModified || (code >= 100 && code < 200) {
		// Bodiless statuses are never compressed.
		c.state = statePass
		c.w.WriteHeader(code)
		return
	}
	c.status = code
	c.decide()
	if c.state == statePass {
		c.w.WriteHeader(code)
	}
	// Otherwise the status is held back until the body decides its encoding.
}

func (c *compressWriter) Write(p []byte) (int, error) {
	switch c.state {
	case statePass:
		return c.w.Write(p)
	case stateCompress:
		return c.enc.Write(p)
	}
	c.decide()
	if c.state == statePass {
		return c.w.Write(p)
	}
	c.buf = append(c.buf, p...)
	if len(c.buf) >= minCompressSize {
		if err := c.startCompress(); err != nil {
			return 0, err
		}
	}
	return len(p), nil
}

// Flush implements http.Flusher. Flushing before the compression decision
// has been made commits the response to identity so the buffered bytes can
// go out on the wire immediately.
func (c *compressWriter) Flush() {
	switch c.state {
	case stateCompress:
		if c.enc != nil {
			c.enc.Flush()
		}
	case stateBuffer:
		c.setVaryIfCompressible()
		c.writeHeader(c.status)
		c.flushBuf()
		c.state = statePass
	}
	if f, ok := c.w.(http.Flusher); ok {
		f.Flush()
	}
}

// Unwrap lets http.ResponseController reach the wrapped writer.
func (c *compressWriter) Unwrap() http.ResponseWriter { return c.w }

// decide runs once, at the first WriteHeader or Write, when the handler's
// content type is known. If compression is off the table the wrapper
// commits to passthrough right away so headers go out with normal timing.
func (c *compressWriter) decide() {
	if c.decided {
		return
	}
	c.decided = true
	if c.wouldCompress() {
		return // keep buffering until the size threshold or close
	}
	c.setVaryIfCompressible()
	c.state = statePass
}

func (c *compressWriter) wouldCompress() bool {
	if c.encoding == "" {
		return false
	}
	h := c.w.Header()
	if h.Get("Content-Encoding") != "" {
		return false // handler already encoded the body
	}
	return compressibleContentType(h.Get("Content-Type"))
}

// startCompress commits to the negotiated encoding: headers are finalised,
// Content-Length is dropped (the body is now chunked), and the buffer is
// pushed through a freshly created encoder.
func (c *compressWriter) startCompress() error {
	h := c.w.Header()
	h.Set("Content-Encoding", c.encoding)
	h.Del("Content-Length")
	varyAcceptEncoding(h)
	c.writeHeader(c.status)
	var enc flushCloser
	if c.encoding == "br" {
		enc = brotli.NewWriterLevel(c.w, brotliLevel)
	} else {
		gw, err := gzip.NewWriterLevel(c.w, gzipLevel)
		if err != nil {
			return err
		}
		enc = gw
	}
	c.enc = enc
	c.state = stateCompress
	buf := c.buf
	c.buf = nil
	if len(buf) > 0 {
		if _, err := enc.Write(buf); err != nil {
			return err
		}
	}
	return nil
}

// close finishes the response when the handler returns: small buffered
// bodies ship as identity, active encoders are flushed and closed.
func (c *compressWriter) close() {
	switch c.state {
	case stateCompress:
		if c.enc != nil {
			c.enc.Close()
		}
	case stateBuffer:
		if c.status == 0 && len(c.buf) == 0 {
			return // nothing written; let net/http synthesize the response
		}
		c.setVaryIfCompressible()
		c.writeHeader(c.status)
		c.flushBuf()
	}
}

func (c *compressWriter) writeHeader(code int) {
	if c.headerSet {
		return
	}
	c.headerSet = true
	if code == 0 {
		code = http.StatusOK
	}
	c.w.WriteHeader(code)
}

func (c *compressWriter) flushBuf() {
	if len(c.buf) > 0 {
		c.w.Write(c.buf)
		c.buf = nil
	}
}

// setVaryIfCompressible marks compressible responses as varying with
// Accept-Encoding even when they ship as identity (negotiation loss, small
// body, early flush), keeping shared caches honest.
func (c *compressWriter) setVaryIfCompressible() {
	h := c.w.Header()
	if h.Get("Content-Encoding") == "" && compressibleContentType(h.Get("Content-Type")) {
		varyAcceptEncoding(h)
	}
}

// compressibleContentType reports whether mediaType (parameters stripped)
// is worth encoding: the atsu.moe set of web text formats plus any +json
// or +xml structured suffix.
func compressibleContentType(mediaType string) bool {
	if mediaType == "" {
		return false
	}
	if i := strings.IndexByte(mediaType, ';'); i >= 0 {
		mediaType = mediaType[:i]
	}
	mediaType = strings.ToLower(strings.TrimSpace(mediaType))
	switch mediaType {
	case "text/html", "text/css", "text/javascript", "application/javascript", "application/json":
		return true
	}
	return strings.HasSuffix(mediaType, "+json") || strings.HasSuffix(mediaType, "+xml")
}

// varyAcceptEncoding appends Accept-Encoding to the Vary header unless it
// is already listed (or Vary is *).
func varyAcceptEncoding(h http.Header) {
	for _, v := range h.Values("Vary") {
		for _, field := range strings.Split(v, ",") {
			field = strings.TrimSpace(field)
			if field == "*" || strings.EqualFold(field, "accept-encoding") {
				return
			}
		}
	}
	h.Add("Vary", "Accept-Encoding")
}

// preferredEncoding picks the response encoding for an Accept-Encoding
// value: "br" when brotli is acceptable, else "gzip", else "" for identity.
// An explicit q=0 refuses an encoding, unlisted codings inherit the
// wildcard q-value, and brotli wins ties.
func preferredEncoding(accept string) string {
	if strings.TrimSpace(accept) == "" {
		return ""
	}
	var br, gz, star float64
	var hasBr, hasGz, hasStar bool
	for _, part := range strings.Split(accept, ",") {
		q := 1.0
		token := part
		if sem := strings.IndexByte(part, ';'); sem >= 0 {
			token = part[:sem]
			for _, param := range strings.Split(part[sem+1:], ";") {
				if val, ok := strings.CutPrefix(strings.TrimSpace(param), "q="); ok {
					if parsed, err := strconv.ParseFloat(strings.TrimSpace(val), 64); err == nil {
						q = parsed
					}
				}
			}
		}
		switch strings.ToLower(strings.TrimSpace(token)) {
		case "br":
			br, hasBr = q, true
		case "gzip", "x-gzip":
			gz, hasGz = q, true
		case "*":
			star, hasStar = q, true
		}
	}
	brQ, gzQ := -1.0, -1.0 // -1: not mentioned, not even via the wildcard
	if hasBr {
		brQ = br
	} else if hasStar {
		brQ = star
	}
	if hasGz {
		gzQ = gz
	} else if hasStar {
		gzQ = star
	}
	switch {
	case brQ > 0 && brQ >= gzQ:
		return "br"
	case gzQ > 0:
		return "gzip"
	default:
		return ""
	}
}
