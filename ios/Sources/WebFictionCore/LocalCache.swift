import Foundation

/// Disk-backed LRU cache for offline reading:
/// - prose chapter HTML (`chapters/ch_{id}.html`)
/// - comic page manifests (`manifests/ch_{id}.json`)
/// - binary image blobs (`blobs/{safeKey}` for `/img/{key}` covers, illustrations & comic pages)
/// - offline JSON snapshots (`snapshots/library.json`, `snapshots/inbox.json`, `snapshots/work_{id}.json`)
public actor LocalCache {
    public let rootURL: URL
    private let chaptersDir: URL
    private let manifestsDir: URL
    private let blobsDir: URL
    private let snapshotsDir: URL
    private let maxBytes: Int64

    public init(directory: URL, maxBytes: Int64 = 500 * 1024 * 1024) {
        self.rootURL = directory
        self.chaptersDir = directory.appendingPathComponent("chapters", isDirectory: true)
        self.manifestsDir = directory.appendingPathComponent("manifests", isDirectory: true)
        self.blobsDir = directory.appendingPathComponent("blobs", isDirectory: true)
        self.snapshotsDir = directory.appendingPathComponent("snapshots", isDirectory: true)
        self.maxBytes = maxBytes
        let fm = FileManager.default
        for dir in [chaptersDir, manifestsDir, blobsDir, snapshotsDir] {
            try? fm.createDirectory(at: dir, withIntermediateDirectories: true)
        }
    }

    // MARK: - Chapter HTML

    private func chapterURL(_ chapterID: Int) -> URL {
        chaptersDir.appendingPathComponent("ch_\(chapterID).html")
    }

    public func chapterHTML(_ chapterID: Int) -> String? {
        let url = chapterURL(chapterID)
        guard let data = try? Data(contentsOf: url),
              let html = String(data: data, encoding: .utf8) else {
            return nil
        }
        touch(url)
        return html
    }

    public func hasChapter(_ chapterID: Int) -> Bool {
        FileManager.default.fileExists(atPath: chapterURL(chapterID).path)
            || FileManager.default.fileExists(atPath: manifestURL(chapterID).path)
    }

    public func saveChapterHTML(_ chapterID: Int, html: String) {
        guard let data = html.data(using: .utf8) else { return }
        try? data.write(to: chapterURL(chapterID), options: .atomic)
        evictIfNeeded()
    }

    public func removeChapter(_ chapterID: Int) {
        let fm = FileManager.default
        try? fm.removeItem(at: chapterURL(chapterID))
        try? fm.removeItem(at: manifestURL(chapterID))
    }

    public func cachedChapterIDs() -> Set<Int> {
        var ids = Set<Int>()
        for dir in [chaptersDir, manifestsDir] {
            guard let files = try? FileManager.default.contentsOfDirectory(at: dir, includingPropertiesForKeys: nil) else {
                continue
            }
            for file in files {
                let name = file.deletingPathExtension().lastPathComponent
                if name.hasPrefix("ch_"), let id = Int(name.dropFirst(3)) {
                    ids.insert(id)
                }
            }
        }
        return ids
    }

    // MARK: - Comic Page Manifests

    private func manifestURL(_ chapterID: Int) -> URL {
        manifestsDir.appendingPathComponent("ch_\(chapterID).json")
    }

    public func pageManifest(_ chapterID: Int) -> [PageDto]? {
        let url = manifestURL(chapterID)
        guard let data = try? Data(contentsOf: url),
              let pages = try? JSONDecoder().decode([PageDto].self, from: data) else {
            return nil
        }
        touch(url)
        return pages
    }

    public func savePageManifest(_ chapterID: Int, pages: [PageDto]) {
        guard let data = try? JSONEncoder().encode(pages) else { return }
        try? data.write(to: manifestURL(chapterID), options: .atomic)
    }

    // MARK: - Binary Blobs (`/img/{key}`)

    private func blobURL(_ key: String) -> URL {
        let safe = key.replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "..", with: "_")
        return blobsDir.appendingPathComponent(safe)
    }

    public func blob(_ key: String) -> Data? {
        let url = blobURL(key)
        guard let data = try? Data(contentsOf: url) else { return nil }
        touch(url)
        return data
    }

    public func saveBlob(_ key: String, data: Data) {
        try? data.write(to: blobURL(key), options: .atomic)
        evictIfNeeded()
    }

    // MARK: - Snapshots (offline library / inbox / work views)

    private func snapshotURL(_ name: String) -> URL {
        snapshotsDir.appendingPathComponent("\(name).json")
    }

    public func saveSnapshot<T: Encodable>(_ value: T, name: String) {
        guard let data = try? JSONEncoder().encode(value) else { return }
        try? data.write(to: snapshotURL(name), options: .atomic)
    }

    public func loadSnapshot<T: Decodable>(_ type: T.Type, name: String) -> T? {
        guard let data = try? Data(contentsOf: snapshotURL(name)) else { return nil }
        return try? JSONDecoder().decode(type, from: data)
    }

    // MARK: - Size & Eviction

    public func totalSizeBytes() -> Int64 {
        let fm = FileManager.default
        var sum: Int64 = 0
        for dir in [chaptersDir, manifestsDir, blobsDir, snapshotsDir] {
            guard let files = try? fm.contentsOfDirectory(at: dir, includingPropertiesForKeys: [.fileSizeKey]) else {
                continue
            }
            for f in files {
                if let sz = try? f.resourceValues(forKeys: [.fileSizeKey]).fileSize {
                    sum += Int64(sz)
                }
            }
        }
        return sum
    }

    public func formattedSize() -> String {
        let b = Double(totalSizeBytes())
        if b >= 1_000_000_000 { return String(format: "%.2f GB", b / 1_000_000_000) }
        if b >= 1_000_000 { return String(format: "%.1f MB", b / 1_000_000) }
        if b >= 1_000 { return String(format: "%.0f KB", b / 1_000) }
        return "\(Int(b)) B"
    }

    public func clearAll() {
        let fm = FileManager.default
        for dir in [chaptersDir, manifestsDir, blobsDir, snapshotsDir] {
            try? fm.removeItem(at: dir)
            try? fm.createDirectory(at: dir, withIntermediateDirectories: true)
        }
    }

    private func touch(_ url: URL) {
        try? FileManager.default.setAttributes([.modificationDate: Date()], ofItemAtPath: url.path)
    }

    private func evictIfNeeded() {
        var current = totalSizeBytes()
        guard current > maxBytes else { return }
        let fm = FileManager.default
        var candidates: [(URL, Date, Int64)] = []
        for dir in [chaptersDir, blobsDir] {
            guard let files = try? fm.contentsOfDirectory(
                at: dir,
                includingPropertiesForKeys: [.contentModificationDateKey, .fileSizeKey]
            ) else { continue }
            for f in files {
                let rv = try? f.resourceValues(forKeys: [.contentModificationDateKey, .fileSizeKey])
                candidates.append((f, rv?.contentModificationDate ?? .distantPast, Int64(rv?.fileSize ?? 0)))
            }
        }
        candidates.sort { $0.1 < $1.1 }
        for (url, _, sz) in candidates {
            if current <= maxBytes { break }
            try? fm.removeItem(at: url)
            current -= sz
        }
    }
}
