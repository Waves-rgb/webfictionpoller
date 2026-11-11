package httpx

import (
	"fmt"
	"net/http"
	"strings"
	"sync"
	"time"
)

// ServerTiming stamps a "Server-Timing: app;dur=X.Y" header measuring the
// time from request start to the first WriteHeader or Write (or to the end
// of the handler when it never writes). The header is set at most once per
// response, just before it is committed.
func ServerTiming(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		tw := &timingWriter{w: w, start: time.Now()}
		defer tw.stamp()
		next.ServeHTTP(tw, r)
	})
}

// timingWriter records time-to-first-byte and stamps the Server-Timing
// header immediately before the response is committed.
type timingWriter struct {
	w     http.ResponseWriter
	start time.Time
	once  sync.Once
}

func (t *timingWriter) WriteHeader(code int) {
	t.stamp()
	t.w.WriteHeader(code)
}

func (t *timingWriter) Write(p []byte) (int, error) {
	t.stamp()
	return t.w.Write(p)
}

// Flush implements http.Flusher, stamping first so the metric rides along
// with the first committed bytes.
func (t *timingWriter) Flush() {
	t.stamp()
	if f, ok := t.w.(http.Flusher); ok {
		f.Flush()
	}
}

// Unwrap lets http.ResponseController reach the wrapped writer.
func (t *timingWriter) Unwrap() http.ResponseWriter { return t.w }

func (t *timingWriter) Header() http.Header { return t.w.Header() }

// stamp writes the header exactly once: dur is milliseconds since start
// with one decimal place. A handler-supplied Server-Timing value is kept.
func (t *timingWriter) stamp() {
	t.once.Do(func() {
		dur := float64(time.Since(t.start).Microseconds()) / 1000
		value := fmt.Sprintf("app;dur=%.1f", dur)
		h := t.w.Header()
		if existing := h.Get("Server-Timing"); existing == "" {
			h.Set("Server-Timing", value)
		} else if !strings.Contains(existing, "app;dur") {
			h.Add("Server-Timing", value)
		}
	})
}
