package httpx

import (
	"net/http"
	"time"
)

// outboundTransport is shared by every client NewOutboundClient returns, so
// pollers, webhook callers, and provider fetches reuse one pool of
// keep-alive connections instead of each rebuilding the TCP/TLS handshake.
var outboundTransport = &http.Transport{
	Proxy:                 http.ProxyFromEnvironment,
	MaxIdleConns:          100,
	MaxIdleConnsPerHost:   8,
	IdleConnTimeout:       90 * time.Second,
	TLSHandshakeTimeout:   10 * time.Second,
	ExpectContinueTimeout: 1 * time.Second,
	ForceAttemptHTTP2:     true,
}

// NewOutboundClient returns an http.Client for outbound calls with the
// given per-call Timeout. All clients share outboundTransport; the timeout
// is set per caller because it bounds the whole request, transport included.
func NewOutboundClient(timeout time.Duration) *http.Client {
	return &http.Client{
		Timeout:   timeout,
		Transport: outboundTransport,
	}
}
