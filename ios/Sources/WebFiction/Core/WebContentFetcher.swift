#if canImport(WebKit) && canImport(UIKit)
import Foundation
import WebKit

/// Headless WKWebView fallback for fetching chapter HTML directly on the phone
/// when the server cannot clear a Cloudflare managed challenge (e.g. SpaceBattles
/// thread HTML). The fetched HTML is then pushed back to `/api/v2/chapters/{id}/cache`.
@MainActor
final class WebContentFetcher: NSObject {
    static let shared = WebContentFetcher()

    private var webView: WKWebView?
    private var continuation: CheckedContinuation<String, Error>?
    private var currentProvider = ""
    private var currentPostID: String?
    private var attempts = 0
    private var timeoutTask: Task<Void, Never>?

    private override init() { super.init() }

    func fetch(url: URL, provider: String, postID: String? = nil) async throws -> String {
        if continuation != nil {
            fail(NSError(domain: "WebContentFetcher", code: -4, userInfo: [NSLocalizedDescriptionKey: "Another web fetch is already running."]))
        }
        self.currentPostID = postID ?? extractPostID(from: url)
        return try await withCheckedThrowingContinuation { continuation in
            self.continuation = continuation
            self.attempts = 0
            self.startFetch(url: url, provider: provider)
        }
    }

    private func extractPostID(from url: URL) -> String? {
        if let frag = url.fragment, frag.hasPrefix("post-") {
            return String(frag.dropFirst(5))
        }
        let comps = url.pathComponents
        if let idx = comps.firstIndex(of: "posts"), idx + 1 < comps.count {
            return comps[idx + 1]
        }
        return nil
    }

    private func startFetch(url: URL, provider: String) {
        currentProvider = provider
        let config = WKWebViewConfiguration()
        let wv = WKWebView(frame: .zero, configuration: config)
        wv.navigationDelegate = self
        wv.configuration.userContentController.add(self, name: "contentExtractor")
        self.webView = wv
        wv.load(URLRequest(url: url))

        timeoutTask?.cancel()
        timeoutTask = Task { [weak self] in
            try? await Task.sleep(nanoseconds: 45_000_000_000)
            guard !Task.isCancelled else { return }
            self?.fail(URLError(.timedOut))
        }
    }

    private func cleanup() {
        timeoutTask?.cancel()
        timeoutTask = nil
        webView?.stopLoading()
        webView?.configuration.userContentController.removeScriptMessageHandler(forName: "contentExtractor")
        webView = nil
    }

    private func startPollingForContent() {
        Task { [weak self] in
            guard let self else { return }
            while !Task.isCancelled {
                guard let wv = self.webView else { return }
                self.attempts += 1
                let title: String = await withCheckedContinuation { cont in
                    wv.evaluateJavaScript("document.title") { result, _ in
                        cont.resume(returning: (result as? String) ?? "")
                    }
                }
                if title.contains("Just a moment") || title.contains("Attention Required") {
                    if self.attempts > 30 {
                        self.fail(NSError(
                            domain: "WebContentFetcher",
                            code: -2,
                            userInfo: [NSLocalizedDescriptionKey: "Cloudflare challenge did not clear after 30s."]
                        ))
                        return
                    }
                    try? await Task.sleep(nanoseconds: 1_000_000_000)
                    continue
                }
                self.injectExtractionJS()
                return
            }
        }
    }

    private func injectExtractionJS() {
        guard let wv = self.webView else { return }
        let js = makeExtractionJS(provider: currentProvider)
        wv.evaluateJavaScript(js) { [weak self] _, error in
            if let error {
                Task { @MainActor in self?.fail(error) }
            }
        }
    }

    private func fail(_ error: Error) {
        cleanup()
        continuation?.resume(throwing: error)
        continuation = nil
    }

    private func makeExtractionJS(provider: String) -> String {
        switch provider {
        case "royalroad":
            return extractElJS("document.querySelector('.chapter-content') || document.querySelector('.portlet-body')")
        case "dreamytranslations":
            return extractElJS("document.querySelector('article.chapter-content') || document.querySelector('.chapter-content')")
        case "spacebattles", "sufficientvelocity", "questionablequesting":
            let pid = currentPostID ?? ""
            let selector = pid.isEmpty ? "article[data-content]" : #"article[data-content=\"post-\#(pid)\"]"#
            return """
            (function() {
                var target = document.querySelector('\(selector)');
                if (target) {
                    var bb = target.querySelector('div.bbWrapper') || target.querySelector('.messageContent');
                    if (bb) { window.webkit.messageHandlers.contentExtractor.postMessage(bb.innerHTML); return; }
                }
                window.webkit.messageHandlers.contentExtractor.postMessage('ERROR:NO_CONTENT_FOUND');
            })();
            """
        case "ao3":
            return extractElJS("document.querySelector('div.userstuff') || document.querySelector('#chapters div.userstuff')")
        case "fanfictionnet":
            return extractElJS("document.querySelector('#storytext')")
        default:
            return extractElJS("document.querySelector('article') || document.body")
        }
    }

    private func extractElJS(_ selector: String) -> String {
        """
        (function() {
            var el = \(selector);
            window.webkit.messageHandlers.contentExtractor.postMessage(el ? el.innerHTML : 'ERROR:NO_CONTENT_FOUND');
        })();
        """
    }
}

extension WebContentFetcher: WKNavigationDelegate, WKScriptMessageHandler {
    func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
        let body = message.body as? String ?? ""
        if body.hasPrefix("ERROR:") || body.isEmpty {
            self.fail(NSError(domain: "WebContentFetcher", code: -3, userInfo: [NSLocalizedDescriptionKey: body.isEmpty ? "Empty content extracted." : body]))
            return
        }
        self.cleanup()
        self.continuation?.resume(returning: body)
        self.continuation = nil
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        Task { @MainActor in
            try? await Task.sleep(nanoseconds: 1_000_000_000)
            self.startPollingForContent()
        }
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        self.fail(error)
    }
}
#endif
