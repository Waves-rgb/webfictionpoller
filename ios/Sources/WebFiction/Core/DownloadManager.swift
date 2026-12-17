#if canImport(SwiftUI)
import Foundation
import WebFictionCore

/// Progress entry for an active offline download batch.
struct DownloadTaskInfo: Identifiable, Sendable {
    let id: Int // workID
    let workTitle: String
    let kind: WorkKind
    var completed: Int
    var total: Int
    var failed: Int
    var currentTitle: String

    var progress: Double {
        guard total > 0 else { return 0 }
        return Double(completed + failed) / Double(total)
    }
}

/// Coordinates on-device offline caching of prose chapters (HTML + inline
/// `/img/*` blobs + headless Cloudflare fallback + bidirectional server push)
/// and comic chapters (page manifest + page images).
@MainActor
@Observable
final class DownloadManager {
    private let client: WFPClient
    private let cache: LocalCache

    var activeTasks: [Int: DownloadTaskInfo] = [:]
    var cachedChapterIDs: Set<Int> = []
    var totalCacheSize: String = "0 B"

    private var runningHandles: [Int: Task<Void, Never>] = [:]

    init(client: WFPClient, cache: LocalCache) {
        self.client = client
        self.cache = cache
    }

    func refreshCacheStats() async {
        cachedChapterIDs = await cache.cachedChapterIDs()
        totalCacheSize = await cache.formattedSize()
    }

    /// Loads one prose chapter: LocalCache → server `/api/v2/chapters/{id}/content`
    /// → headless WKWebView Cloudflare fallback (pushing back to server cache).
    func fetchProseChapter(
        chapterID: Int,
        fallbackURL: String? = nil,
        provider: String? = nil,
        forceRefresh: Bool = false
    ) async throws -> String {
        if !forceRefresh, let cached = await cache.chapterHTML(chapterID), !cached.isEmpty {
            return cached
        }
        let res = try await client.chapterContent(id: chapterID)
        if let html = res.html, !html.isEmpty {
            await cache.saveChapterHTML(chapterID, html: html)
            await cacheInlineImages(in: html)
            cachedChapterIDs.insert(chapterID)
            totalCacheSize = await cache.formattedSize()
            return html
        }
        if res.premium == true {
            throw APIError.premium
        }
        // Fallback: fetch directly on phone via headless WKWebView (solves CF)
        // and push the HTML back to the server's sanitised cache.
        if let urlStr = res.url ?? fallbackURL, let url = URL(string: urlStr) {
            let prov = res.provider ?? provider ?? ""
            let html = try await WebContentFetcher.shared.fetch(url: url, provider: prov)
            await cache.saveChapterHTML(chapterID, html: html)
            cachedChapterIDs.insert(chapterID)
            totalCacheSize = await cache.formattedSize()
            // Push back to server asynchronously so every other device benefits.
            Task.detached { [client] in
                try? await client.pushChapterCache(chapterID: chapterID, html: html)
            }
            return html
        }
        throw APIError.server(status: 404, code: "no_content", message: "Chapter text is not available yet.")
    }

    /// Fetches and caches all pages of one comic chapter.
    func fetchComicChapter(chapterID: Int) async throws -> [PageDto] {
        var manifest = try await client.pageManifest(chapterID: chapterID)
        if manifest.pages.isEmpty || manifest.pages.contains(where: { $0.blobKey == nil && $0.state != .error }) {
            try? await client.triggerComicFetch(chapterID: chapterID)
            for _ in 0..<25 {
                try? await Task.sleep(nanoseconds: 1_500_000_000)
                manifest = try await client.pageManifest(chapterID: chapterID)
                let stillPending = manifest.pages.isEmpty || manifest.pages.contains { $0.state == .pending }
                if !stillPending { break }
            }
        }
        await cache.savePageManifest(chapterID, pages: manifest.pages)
        for page in manifest.pages {
            guard let key = page.blobKey else { continue }
            if await cache.blob(key) == nil {
                if let data = try? await client.fetchBlob(key: key) {
                    await cache.saveBlob(key, data: data)
                }
            }
        }
        cachedChapterIDs.insert(chapterID)
        totalCacheSize = await cache.formattedSize()
        return manifest.pages
    }

    /// Downloads a batch of chapters for one work in the background.
    func downloadChapters(work: WorkDto, chapters: [ChapterDto], provider: String?) {
        let targets = chapters.filter { !cachedChapterIDs.contains($0.id) }
        guard !targets.isEmpty else { return }

        runningHandles[work.id]?.cancel()
        activeTasks[work.id] = DownloadTaskInfo(
            id: work.id,
            workTitle: work.title,
            kind: work.kind,
            completed: 0,
            total: targets.count,
            failed: 0,
            currentTitle: targets.first?.displayTitle ?? ""
        )

        let task = Task { [weak self] in
            guard let self else { return }
            for ch in targets {
                if Task.isCancelled { break }
                self.activeTasks[work.id]?.currentTitle = ch.displayTitle
                do {
                    if work.kind == .comic {
                        _ = try await self.fetchComicChapter(chapterID: ch.id)
                    } else {
                        _ = try await self.fetchProseChapter(
                            chapterID: ch.id,
                            fallbackURL: ch.url,
                            provider: provider
                        )
                    }
                    self.activeTasks[work.id]?.completed += 1
                } catch {
                    self.activeTasks[work.id]?.failed += 1
                }
            }
            self.activeTasks.removeValue(forKey: work.id)
            self.runningHandles.removeValue(forKey: work.id)
            await self.refreshCacheStats()
        }
        runningHandles[work.id] = task
    }

    func cancelDownload(workID: Int) {
        runningHandles[workID]?.cancel()
        runningHandles.removeValue(forKey: workID)
        activeTasks.removeValue(forKey: workID)
    }

    func clearCache() async {
        for handle in runningHandles.values { handle.cancel() }
        runningHandles.removeAll()
        activeTasks.removeAll()
        await cache.clearAll()
        await refreshCacheStats()
    }

    /// Scans sanitised chapter HTML for `/img/{key}` assets and caches them locally.
    func cacheInlineImages(in html: String) async {
        let keys = Self.extractBlobKeys(from: html)
        for key in keys {
            if await cache.blob(key) != nil { continue }
            if let data = try? await client.fetchBlob(key: key) {
                await cache.saveBlob(key, data: data)
            }
        }
    }

    nonisolated static func extractBlobKeys(from html: String) -> [String] {
        guard let regex = try? NSRegularExpression(pattern: #"src="(/img/([^"]+))""#) else {
            return []
        }
        let ns = html as NSString
        let matches = regex.matches(in: html, range: NSRange(location: 0, length: ns.length))
        var seen = Set<String>()
        var out: [String] = []
        for match in matches where match.numberOfRanges >= 3 {
            let key = ns.substring(with: match.range(at: 2))
            if seen.insert(key).inserted { out.append(key) }
        }
        return out
    }
}
#endif
