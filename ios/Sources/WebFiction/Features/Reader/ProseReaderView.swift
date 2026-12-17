#if canImport(SwiftUI) && canImport(WebKit) && canImport(UIKit)
import SwiftUI
import UIKit
import WebKit
import WebFictionCore

/// Serves `wfpimg://{blobKey}` requests inside WKWebView from LocalCache first,
/// falling back to authenticated `WFPClient.fetchBlob(key:)` so inline chapter
/// illustrations work both online (with Bearer auth) and offline.
final class BlobSchemeHandler: NSObject, WKURLSchemeHandler {
    private let client: WFPClient
    private let cache: LocalCache

    init(client: WFPClient, cache: LocalCache) {
        self.client = client
        self.cache = cache
    }

    func webView(_ webView: WKWebView, start urlSchemeTask: any WKURLSchemeTask) {
        guard let url = urlSchemeTask.request.url else {
            urlSchemeTask.didFailWithError(URLError(.badURL))
            return
        }
        let key = (url.host ?? "") + url.path
        let cleanKey = key.hasPrefix("/") ? String(key.dropFirst()) : key
        guard !cleanKey.isEmpty else {
            urlSchemeTask.didFailWithError(URLError(.badURL))
            return
        }
        let client = self.client
        let cache = self.cache
        // Weak reference avoidance: finish cleanly if task is cancelled.
        let taskBox = UncheckedTaskBox(task: urlSchemeTask)
        Task.detached {
            do {
                let data: Data
                if let hit = await cache.blob(cleanKey) {
                    data = hit
                } else {
                    let fetched = try await client.fetchBlob(key: cleanKey)
                    await cache.saveBlob(cleanKey, data: fetched)
                    data = fetched
                }
                let mime = Self.guessMime(data)
                let response = URLResponse(url: url, mimeType: mime, expectedContentLength: data.count, textEncodingName: nil)
                await MainActor.run {
                    taskBox.task.didReceive(response)
                    taskBox.task.didReceive(data)
                    taskBox.task.didFinish()
                }
            } catch {
                await MainActor.run {
                    taskBox.task.didFailWithError(error)
                }
            }
        }
    }

    func webView(_ webView: WKWebView, stop urlSchemeTask: any WKURLSchemeTask) {}

    nonisolated private static func guessMime(_ data: Data) -> String {
        if data.starts(with: [0x89, 0x50, 0x4E, 0x47]) { return "image/png" }
        if data.starts(with: [0xFF, 0xD8, 0xFF]) { return "image/jpeg" }
        if data.starts(with: [0x47, 0x49, 0x46]) { return "image/gif" }
        if data.count > 12, String(data: data.prefix(4), encoding: .ascii) == "RIFF" { return "image/webp" }
        return "application/octet-stream"
    }
}

private final class UncheckedTaskBox: @unchecked Sendable {
    let task: any WKURLSchemeTask
    init(task: any WKURLSchemeTask) { self.task = task }
}

struct ProseReaderView: View {
    @Environment(AppState.self) private var app
    @StateObject private var tts = TTSManager.shared

    let workID: Int
    let workTitle: String
    let chapters: [ChapterDto]
    let provider: String?

    @State private var currentChapterID: Int
    @State private var htmlContent: String = ""
    @State private var loading: Bool = true
    @State private var errorMessage: String?
    @State private var barsHidden: Bool = false
    @State private var showSettings: Bool = false
    @State private var showTTSBar: Bool = false
    @State private var progressFraction: Double = 0
    @State private var initialFraction: Double = 0
    @State private var initialAnchor: String? = nil
    @State private var isRead: Bool = false
    @State private var webViewRef: WKWebView?
    @State private var saveDebounceTask: Task<Void, Never>?

    init(workID: Int, workTitle: String, initialChapterID: Int, chapters: [ChapterDto], provider: String?) {
        self.workID = workID
        self.workTitle = workTitle
        self.chapters = chapters
        self.provider = provider
        _currentChapterID = State(initialValue: initialChapterID)
    }

    private var currentIndex: Int {
        chapters.firstIndex { $0.id == currentChapterID } ?? 0
    }

    private var currentChapter: ChapterDto? {
        chapters.first { $0.id == currentChapterID }
    }

    private var prevChapter: ChapterDto? {
        currentIndex > 0 ? chapters[currentIndex - 1] : nil
    }

    private var nextChapter: ChapterDto? {
        currentIndex + 1 < chapters.count ? chapters[currentIndex + 1] : nil
    }

    private var settings: ReaderSettings { app.readerSettings }

    var body: some View {
        VStack(spacing: 0) {
            // Thin ink progress line (never red — vermilion is reserved for plates).
            GeometryReader { geo in
                Rectangle()
                    .fill(settings.theme.swiftFG)
                    .frame(width: max(0, geo.size.width * min(max(progressFraction, 0), 1)), height: 2.5)
            }
            .frame(height: 2.5)
            .background(settings.theme.swiftBG)

            ZStack {
                ProseWebView(
                    html: rewrittenHTML,
                    css: settings.css(),
                    initialFraction: initialFraction,
                    initialAnchor: initialAnchor,
                    bgColor: settings.theme.swiftBG,
                    client: app.client,
                    cache: app.cache,
                    onScroll: { fraction, anchor in
                        progressFraction = fraction
                        scheduleProgressSave(fraction: fraction, anchor: anchor)
                    },
                    onWebViewReady: { wv in webViewRef = wv },
                    onTapZone: { zone in handleTapZone(zone) }
                )

                if loading {
                    VStack(spacing: 10) {
                        ProgressView()
                        Text("Loading chapter…")
                            .font(.caption)
                            .foregroundStyle(settings.theme.swiftSecondary)
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(settings.theme.swiftBG)
                } else if let errorMessage {
                    VStack(spacing: 14) {
                        Text(errorMessage)
                            .font(.subheadline)
                            .multilineTextAlignment(.center)
                            .foregroundStyle(settings.theme.swiftFG)
                            .padding(.horizontal, 24)
                        HStack(spacing: 12) {
                            Button("Retry") { Task { await loadChapter(force: true) } }
                                .buttonStyle(.borderedProminent)
                            if let urlStr = currentChapter?.url, let url = URL(string: urlStr) {
                                Link("Open at source", destination: url)
                                    .buttonStyle(.bordered)
                            }
                        }
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(settings.theme.swiftBG)
                }
            }

            if showTTSBar && !barsHidden {
                NowPlayingBar(tts: tts, isPresented: $showTTSBar, theme: settings.theme)
                    .transition(.move(edge: .bottom).combined(with: .opacity))
            }

            if !barsHidden {
                bottomControls
            }
        }
        .background(settings.theme.swiftBG.ignoresSafeArea())
        .navigationTitle(barsHidden ? "" : (currentChapter?.displayTitle ?? workTitle))
        .navigationBarTitleDisplayMode(.inline)
        .toolbar(barsHidden ? .hidden : .visible, for: .navigationBar)
        .toolbar(.hidden, for: .tabBar)
        .toolbarBackground(settings.theme.swiftBG, for: .navigationBar)
        .toolbarColorScheme(settings.theme.colorScheme, for: .navigationBar)
        .toolbar {
            ToolbarItemGroup(placement: .topBarTrailing) {
                Button { toggleTTS() } label: {
                    Image(systemName: (tts.isSpeaking || tts.isPaused) ? "speaker.wave.3.fill" : "speaker.wave.2")
                }
                Button { showSettings = true } label: {
                    Image(systemName: "textformat")
                }
                Button { Task { await toggleMarkRead() } } label: {
                    Image(systemName: isRead ? "checkmark.circle.fill" : "checkmark.circle")
                        .foregroundStyle(isRead ? WeeklyIssuePalette.okGreen : settings.theme.swiftAccent)
                }
            }
        }
        .sheet(isPresented: $showSettings) {
            ProseSettingsSheet(settings: settings)
                .presentationDetents([.medium])
        }
        .task(id: currentChapterID) {
            await loadChapter(force: false)
        }
        .onDisappear {
            saveDebounceTask?.cancel()
            if tts.isSpeaking || tts.isPaused {
                UserDefaults.standard.set(tts.currentSentenceIndex, forKey: "tts_pos_\(currentChapterID)")
            }
            tts.onSentenceChanged = nil
            tts.onChapterFinished = nil
            let chID = currentChapterID
            let frac = progressFraction
            Task { await app.saveProgress(chapterID: chID, progress: frac, anchor: nil) }
        }
    }

    private var rewrittenHTML: String {
        htmlContent.replacingOccurrences(of: #"src="/img/"#, with: #"src="wfpimg://"#)
    }

    private var bottomControls: some View {
        HStack(spacing: 14) {
            Button {
                if let prev = prevChapter { switchChapter(prev.id) }
            } label: {
                Label("Prev", systemImage: "chevron.left")
                    .font(.caption.weight(.semibold))
            }
            .disabled(prevChapter == nil)

            Spacer()

            Text("\(Int(progressFraction * 100))%")
                .font(.caption.monospacedDigit())
                .foregroundStyle(settings.theme.swiftSecondary)

            Button {
                Task { await toggleMarkRead() }
            } label: {
                Text(isRead ? "Read" : "Mark read")
                    .font(.caption.weight(.semibold))
                    .padding(.horizontal, 10)
                    .padding(.vertical, 5)
                    .background(isRead ? Color.clear : settings.theme.swiftFG)
                    .foregroundStyle(isRead ? settings.theme.swiftSecondary : settings.theme.swiftBG)
                    .overlay(
                        RoundedRectangle(cornerRadius: 2)
                            .stroke(settings.theme.swiftSecondary.opacity(0.4), lineWidth: 1)
                    )
            }

            Spacer()

            Button {
                if let next = nextChapter { switchChapter(next.id) }
            } label: {
                Label("Next", systemImage: "chevron.right")
                    .labelStyle(.titleAndIcon)
                    .font(.caption.weight(.semibold))
            }
            .disabled(nextChapter == nil)
        }
        .foregroundStyle(settings.theme.swiftFG)
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
        .background(settings.theme.swiftBarBG)
        .overlay(alignment: .top) {
            Rectangle().fill(settings.theme.swiftSecondary.opacity(0.25)).frame(height: 1)
        }
    }

    private func handleTapZone(_ zone: String) {
        switch zone {
        case "left":
            if let prev = prevChapter { switchChapter(prev.id) }
        case "right":
            if let next = nextChapter { switchChapter(next.id) }
        default:
            withAnimation(.easeInOut(duration: 0.2)) { barsHidden.toggle() }
        }
    }

    private func switchChapter(_ id: Int) {
        saveDebounceTask?.cancel()
        if tts.isSpeaking || tts.isPaused { tts.stopSpeaking() }
        htmlContent = ""
        progressFraction = 0
        initialFraction = 0
        initialAnchor = nil
        currentChapterID = id
    }

    private func loadChapter(force: Bool) async {
        loading = true
        errorMessage = nil
        let ch = currentChapter
        isRead = ch?.read ?? false

        // Prefer local saved place if present, else server's progress + anchor.
        let localPlace = await app.outbox.loadPlace(chapterID: currentChapterID)
        initialFraction = localPlace?.fraction ?? ch?.progress ?? 0
        initialAnchor = localPlace?.anchor ?? ch?.progressAnchor
        progressFraction = initialFraction

        do {
            htmlContent = try await app.downloads.fetchProseChapter(
                chapterID: currentChapterID,
                fallbackURL: ch?.url,
                provider: provider,
                forceRefresh: force
            )
            loading = false
            // Prefetch next chapter into LocalCache asynchronously.
            if let next = nextChapter {
                let prov = provider
                Task {
                    _ = try? await app.downloads.fetchProseChapter(chapterID: next.id, fallbackURL: next.url, provider: prov)
                }
            }
        } catch {
            errorMessage = error.localizedDescription
            loading = false
        }
    }

    private func scheduleProgressSave(fraction: Double, anchor: String?) {
        saveDebounceTask?.cancel()
        let chID = currentChapterID
        saveDebounceTask = Task {
            try? await Task.sleep(nanoseconds: 1_200_000_000)
            guard !Task.isCancelled else { return }
            await app.saveProgress(chapterID: chID, progress: fraction, anchor: anchor)
        }
    }

    private func toggleMarkRead() async {
        let next = !isRead
        isRead = next
        await app.setChapterRead(chapterID: currentChapterID, read: next, title: currentChapter?.displayTitle)
    }

    // MARK: - TTS Integration

    private func toggleTTS() {
        if tts.isSpeaking || tts.isPaused {
            showTTSBar.toggle()
            if showTTSBar { tts.resumeSpeaking() } else { tts.pauseSpeaking() }
        } else {
            startTTS()
        }
    }

    private func startTTS() {
        guard !htmlContent.isEmpty else { return }
        showTTSBar = true
        barsHidden = false
        tts.onSentenceChanged = { _ in highlightCurrentSentence() }
        tts.onChapterFinished = {
            UserDefaults.standard.removeObject(forKey: "tts_pos_\(currentChapterID)")
            if tts.autoContinue, let next = nextChapter {
                switchChapter(next.id)
                Task {
                    try? await Task.sleep(nanoseconds: 2_000_000_000)
                    if !htmlContent.isEmpty { startTTS() }
                }
            } else {
                showTTSBar = false
            }
        }
        let savedIdx = UserDefaults.standard.integer(forKey: "tts_pos_\(currentChapterID)")
        tts.startSpeaking(
            html: htmlContent,
            workTitle: workTitle,
            chapterTitle: currentChapter?.displayTitle ?? workTitle,
            resumeAt: max(0, savedIdx)
        )
    }

    private func highlightCurrentSentence() {
        guard let wv = webViewRef else { return }
        let prefix = String(tts.currentSentenceText.prefix(40))
            .replacingOccurrences(of: "\\", with: "\\\\")
            .replacingOccurrences(of: "'", with: "\\'")
            .replacingOccurrences(of: "\n", with: " ")
        let js = """
        (function() {
            var shouldHL = \(tts.highlightingEnabled ? "true" : "false");
            var shouldScroll = \(tts.autoScrollEnabled ? "true" : "false");
            var search = '\(prefix)';
            var prev = document.getElementById('tts-current');
            if (prev) { var p = prev.parentNode; p.replaceChild(document.createTextNode(prev.textContent), prev); p.normalize(); }
            var walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT, null, false);
            var found = null;
            while (walker.nextNode()) {
                var t = walker.currentNode.textContent.replace(/[\\s\\u00a0]+/g, ' ').trim();
                if (t.length > 8 && t.indexOf(search) >= 0) { found = walker.currentNode; break; }
            }
            if (found) {
                var span = document.createElement('span');
                span.id = 'tts-current';
                if (shouldHL) span.className = 'tts-highlight';
                found.parentNode.insertBefore(span, found);
                span.appendChild(found);
                if (shouldScroll) span.scrollIntoView({ behavior: 'smooth', block: 'center' });
            }
        })();
        """
        wv.evaluateJavaScript(js, completionHandler: nil)
    }
}

struct ProseSettingsSheet: View {
    @Bindable var settings: ReaderSettings
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            Form {
                Section("Typography") {
                    HStack {
                        Text("Size")
                        Slider(value: $settings.fontSize, in: 14...28, step: 1)
                        Text("\(Int(settings.fontSize))").monospacedDigit().frame(width: 28)
                    }
                    HStack {
                        Text("Spacing")
                        Slider(value: $settings.lineHeight, in: 1.3...2.3, step: 0.05)
                        Text(String(format: "%.2f", settings.lineHeight)).monospacedDigit().frame(width: 38)
                    }
                    HStack {
                        Text("Margins")
                        Slider(value: $settings.margin, in: 8...36, step: 2)
                        Text("\(Int(settings.margin))").monospacedDigit().frame(width: 28)
                    }
                    Picker("Font", selection: $settings.fontChoice) {
                        ForEach(FontChoice.allCases, id: \.self) { f in
                            Text(f.displayName).tag(f)
                        }
                    }
                }
                Section("Theme") {
                    Picker("Theme", selection: $settings.theme) {
                        ForEach(ReaderTheme.allCases, id: \.self) { t in
                            Text(t.displayName).tag(t)
                        }
                    }
                    .pickerStyle(.segmented)
                }
            }
            .navigationTitle("Reader settings")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } }
            }
        }
    }
}

struct ProseWebView: UIViewRepresentable {
    let html: String
    let css: String
    let initialFraction: Double
    let initialAnchor: String?
    let bgColor: Color
    let client: WFPClient
    let cache: LocalCache
    let onScroll: (Double, String?) -> Void
    let onWebViewReady: (WKWebView) -> Void
    let onTapZone: (String) -> Void

    func makeUIView(context: Context) -> WKWebView {
        let config = WKWebViewConfiguration()
        config.setURLSchemeHandler(BlobSchemeHandler(client: client, cache: cache), forURLScheme: "wfpimg")
        config.userContentController.add(context.coordinator, name: "readerTap")

        let tapScript = WKUserScript(source: """
        document.addEventListener('click', function(e) {
            if (e.target.closest('a, button')) return;
            var w = window.innerWidth;
            var x = e.clientX;
            var zone = x < w * 0.25 ? 'left' : (x > w * 0.75 ? 'right' : 'center');
            window.webkit.messageHandlers.readerTap.postMessage(zone);
        }, false);
        """, injectionTime: .atDocumentEnd, forMainFrameOnly: true)
        config.userContentController.addUserScript(tapScript)

        let wv = WKWebView(frame: .zero, configuration: config)
        wv.isOpaque = false
        let uiBG = UIColor(bgColor)
        wv.backgroundColor = uiBG
        wv.scrollView.backgroundColor = uiBG
        wv.navigationDelegate = context.coordinator
        wv.scrollView.delegate = context.coordinator
        onWebViewReady(wv)
        return wv
    }

    func updateUIView(_ wv: WKWebView, context: Context) {
        let coord = context.coordinator
        coord.parent = self
        let uiBG = UIColor(bgColor)
        wv.backgroundColor = uiBG
        wv.scrollView.backgroundColor = uiBG

        if coord.lastHTML != html {
            coord.lastHTML = html
            coord.lastCSS = css
            coord.restored = false
            let doc = """
            <!doctype html><html><head>
            <meta charset="utf-8">
            <meta name="viewport" content="width=device-width,initial-scale=1,maximum-scale=1,user-scalable=no">
            <style id="reader-style">\(css)</style>
            </head><body>\(html)</body></html>
            """
            wv.loadHTMLString(doc, baseURL: nil)
        } else if coord.lastCSS != css {
            coord.lastCSS = css
            let escaped = css.replacingOccurrences(of: "\\", with: "\\\\").replacingOccurrences(of: "`", with: "\\`")
            let js = "(function(){var s=document.getElementById('reader-style');if(s){s.textContent=`\(escaped)`;}})();"
            wv.evaluateJavaScript(js, completionHandler: nil)
        }
    }

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    final class Coordinator: NSObject, WKNavigationDelegate, UIScrollViewDelegate, WKScriptMessageHandler {
        var parent: ProseWebView
        var lastHTML = ""
        var lastCSS = ""
        var restored = false

        init(_ parent: ProseWebView) { self.parent = parent }

        func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
            guard !restored else { return }
            restored = true
            let frac = parent.initialFraction
            let anchor = (parent.initialAnchor ?? "")
                .replacingOccurrences(of: "\\", with: "\\\\")
                .replacingOccurrences(of: "'", with: "\\'")
                .replacingOccurrences(of: "\n", with: " ")
            let js = """
            (function() {
                var anchor = '\(anchor)';
                if (anchor.length >= 12) {
                    var blocks = document.querySelectorAll('p,h1,h2,h3,h4,li,blockquote,pre');
                    for (var i = 0; i < blocks.length; i++) {
                        if ((blocks[i].textContent || '').trim().indexOf(anchor) === 0) {
                            var top = blocks[i].getBoundingClientRect().top + window.scrollY - 12;
                            window.scrollTo(0, Math.max(0, top));
                            return;
                        }
                    }
                }
                var max = Math.max(document.documentElement.scrollHeight - window.innerHeight, 1);
                if (\(frac) > 0) window.scrollTo(0, \(frac) * max);
            })();
            """
            webView.evaluateJavaScript(js, completionHandler: nil)
        }

        func scrollViewDidEndDecelerating(_ scrollView: UIScrollView) {
            reportScroll(scrollView)
        }

        func scrollViewDidEndDragging(_ scrollView: UIScrollView, willDecelerate decelerate: Bool) {
            if !decelerate { reportScroll(scrollView) }
        }

        private func reportScroll(_ scrollView: UIScrollView) {
            let maxY = max(scrollView.contentSize.height - scrollView.bounds.height, 1)
            let frac = min(max(Double(scrollView.contentOffset.y / maxY), 0), 1)
            guard let wv = scrollView.superview as? WKWebView else {
                parent.onScroll(frac, nil)
                return
            }
            let anchorJS = """
            (function() {
                var top = window.scrollY;
                var blocks = document.querySelectorAll('p,h1,h2,h3,h4,li,blockquote');
                for (var i = 0; i < blocks.length; i++) {
                    var r = blocks[i].getBoundingClientRect();
                    if (r.top + top >= top - 4) {
                        return (blocks[i].textContent || '').trim().slice(0, 80);
                    }
                }
                return '';
            })();
            """
            wv.evaluateJavaScript(anchorJS) { [weak self] result, _ in
                let text = (result as? String)?.trimmingCharacters(in: .whitespacesAndNewlines)
                Task { @MainActor in
                    self?.parent.onScroll(frac, (text?.isEmpty == false) ? text : nil)
                }
            }
        }

        func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
            if let zone = message.body as? String {
                Task { @MainActor in self.parent.onTapZone(zone) }
            }
        }
    }
}
#endif
