//go:build ignore

// bench is a minimal stdlib-only HTTP load generator used to measure the
// atsu.moe-model rework before/after deployment (see ATSU_REWORK.md).
//
//	go run scripts/bench.go -url http://host:8080/static/app.css -n 200 -c 10
//	go run scripts/bench.go -url ... -etag '"abc123"'   # 304 revalidation round
//
// It reports RPS, TTFB and full-response latency percentiles, and mean bytes
// per response. Warmup: 5 unmeasured requests.
package main

import (
	"flag"
	"fmt"
	"io"
	"net/http"
	"net/http/httptrace"
	"os"
	"sort"
	"strings"
	"sync"
	"time"
)

type headerFlags []string

func (h *headerFlags) String() string { return strings.Join(*h, ", ") }
func (h *headerFlags) Set(v string) error {
	*h = append(*h, v)
	return nil
}

type result struct {
	ttfb   time.Duration
	total  time.Duration
	bytes  int64
	status int
}

func main() {
	url := flag.String("url", "", "target URL (required)")
	n := flag.Int("n", 200, "total measured requests")
	c := flag.Int("c", 10, "concurrency")
	etag := flag.String("etag", "", "If-None-Match header value (revalidation round)")
	var headers headerFlags
	flag.Var(&headers, "H", "extra request header, 'Key: Value' (repeatable)")
	flag.Parse()
	if *url == "" {
		flag.Usage()
		os.Exit(2)
	}

	client := &http.Client{Timeout: 15 * time.Second}

	do := func(measure bool) result {
		req, _ := http.NewRequest("GET", *url, nil)
		req.Header.Set("Accept-Encoding", "gzip, br, deflate")
		if *etag != "" {
			req.Header.Set("If-None-Match", *etag)
		}
		for _, h := range headers {
			if k, v, ok := strings.Cut(h, ":"); ok {
				req.Header.Set(strings.TrimSpace(k), strings.TrimSpace(v))
			}
		}
		var res result
		start := time.Now()
		var firstByte time.Time
		trace := &httptrace.ClientTrace{
			GotFirstResponseByte: func() { firstByte = time.Now() },
		}
		req = req.WithContext(httptrace.WithClientTrace(req.Context(), trace))
		resp, err := client.Do(req)
		if err != nil {
			res.total = time.Since(start)
			res.status = 0
			return res
		}
		body, _ := io.ReadAll(resp.Body)
		resp.Body.Close()
		res.total = time.Since(start)
		if !firstByte.IsZero() {
			res.ttfb = firstByte.Sub(start)
		}
		res.bytes = int64(len(body))
		res.status = resp.StatusCode
		if measure {
			if enc := resp.Header.Get("Content-Encoding"); enc != "" {
				// bytes above are the DECODED length; recompute wire size via Content-Length when present
				if cl := resp.Header.Get("Content-Length"); cl != "" {
					fmt.Sscanf(cl, "%d", &res.bytes)
				}
			}
		}
		return res
	}

	for i := 0; i < 5; i++ {
		do(false)
	}

	results := make([]result, *n)
	var wg sync.WaitGroup
	jobs := make(chan int, *n)
	for i := 0; i < *n; i++ {
		jobs <- i
	}
	close(jobs)
	t0 := time.Now()
	for w := 0; w < *c; w++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for i := range jobs {
				results[i] = do(true)
			}
		}()
	}
	wg.Wait()
	elapsed := time.Since(t0)

	var ttList, totList []float64
	var bytes int64
	statuses := map[int]int{}
	for _, r := range results {
		if r.status == 0 {
			statuses[0]++
			continue
		}
		ttList = append(ttList, float64(r.ttfb.Microseconds())/1000)
		totList = append(totList, float64(r.total.Microseconds())/1000)
		bytes += r.bytes
		statuses[r.status]++
	}
	pct := func(l []float64, p float64) float64 {
		sort.Float64s(l)
		idx := int(float64(len(l)-1) * p)
		return l[idx]
	}
	ok := len(totList)
	fmt.Printf("url=%s n=%d c=%d\n", *url, ok, *c)
	fmt.Printf("rps=%.1f  ttfb p50=%.1fms p95=%.1fms  total p50=%.1fms p95=%.1fms p99=%.1fms  avg_bytes=%.0f  statuses=%v\n",
		float64(ok)/elapsed.Seconds(),
		pct(ttList, .50), pct(ttList, .95),
		pct(totList, .50), pct(totList, .95), pct(totList, .99),
		float64(bytes)/float64(max(ok, 1)), statuses)
}
