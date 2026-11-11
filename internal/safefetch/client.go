package safefetch

import (
	"context"
	"fmt"
	"net"
	"net/http"
	"time"

	"github.com/linuxnoodle/webfictionpoller/internal/httpx"
)

// safeClient keeps the private-IP guard but rides on the shared tuned
// transport from httpx, so outbound connections pool with every other
// caller (providers, comic page fetches) instead of a private pool.
var safeClient = newSafeClient(15 * time.Second)

func newSafeClient(timeout time.Duration) *http.Client {
	c := httpx.NewOutboundClient(timeout)
	c.Transport = ssrfGuard{next: c.Transport}
	return c
}

// ssrfGuard rejects requests whose host resolves to a private/loopback
// address before delegating to the pooled transport. This mirrors the
// resolve-then-dial check the old custom DialContext performed (the dial
// re-resolved by hostname there too, so the guarantee is identical), with
// the bonus that redirect hops each pass through the guard again.
type ssrfGuard struct{ next http.RoundTripper }

func (g ssrfGuard) RoundTrip(req *http.Request) (*http.Response, error) {
	host := req.URL.Hostname()
	if host == "" {
		return nil, fmt.Errorf("blocked request without host")
	}
	if err := requirePublicHost(req.Context(), host); err != nil {
		return nil, err
	}
	return g.next.RoundTrip(req)
}

// requirePublicHost resolves host and fails when any resolved address is
// private, loopback, or link-local.
func requirePublicHost(ctx context.Context, host string) error {
	if ip := net.ParseIP(host); ip != nil {
		if isPrivate(ip) {
			return fmt.Errorf("blocked private IP: %s", host)
		}
		return nil
	}
	ips, err := net.DefaultResolver.LookupIPAddr(ctx, host)
	if err != nil {
		return fmt.Errorf("resolving %s: %w", host, err)
	}
	for _, ip := range ips {
		if isPrivate(ip.IP) {
			return fmt.Errorf("blocked private IP: %s", ip.IP)
		}
	}
	return nil
}

func isPrivate(ip net.IP) bool {
	if ip.IsLoopback() || ip.IsLinkLocalUnicast() || ip.IsLinkLocalMulticast() {
		return true
	}
	if ip4 := ip.To4(); ip4 != nil {
		return ip4[0] == 10 ||
			(ip4[0] == 172 && ip4[1] >= 16 && ip4[1] <= 31) ||
			(ip4[0] == 192 && ip4[1] == 168) ||
			ip4[0] == 127 ||
			ip4[0] == 0
	}
	if ip.IsPrivate() {
		return true
	}
	return false
}

func Get(url string) (*http.Response, error) {
	req, err := http.NewRequest("GET", url, nil)
	if err != nil {
		return nil, err
	}
	req.Header.Set("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
	return safeClient.Do(req)
}
