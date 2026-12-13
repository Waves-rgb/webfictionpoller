import Foundation

/// One queued offline mutation, persisted to disk and replayed in chronological order.
public struct OutboxItem: Codable, Sendable, Identifiable, Equatable {
    public let key: String
    public let method: String
    public let path: String
    public let body: Data?
    public let queuedAt: TimeInterval

    public var id: String { key }

    public init(key: String, method: String = "POST", path: String, body: Data? = nil, queuedAt: TimeInterval = Date().timeIntervalSince1970) {
        self.key = key
        self.method = method
        self.path = path
        self.body = body
        self.queuedAt = queuedAt
    }
}

/// Locally stored reading place (survives offline restarts and type-size changes).
public struct LocalPlace: Codable, Sendable, Equatable {
    public let fraction: Double
    public let anchor: String?
    public let updatedAt: TimeInterval

    public init(fraction: Double, anchor: String?, updatedAt: TimeInterval = Date().timeIntervalSince1970) {
        self.fraction = min(max(fraction, 0), 1)
        self.anchor = anchor
        self.updatedAt = updatedAt
    }
}

public enum OutboxDeliveryResult: Sendable {
    case delivered
    /// Stop flushing and retain the item (network down, 5xx, 401/403/429).
    case retryLater
    /// Drop the item and continue (permanent 4xx such as 404 or 409).
    case dropPermanent
}

/// Thread-safe, disk-persisted offline mutation outbox and local reading-place store.
/// Coalesces repeated updates for the same logical `key` (e.g. `progress:42`).
public actor OfflineOutbox {
    private let fileURL: URL
    private let placesURL: URL
    private let maxItems: Int
    private var items: [OutboxItem] = []
    private var places: [String: LocalPlace] = [:]
    private var isFlushing = false

    public init(directory: URL, maxItems: Int = 300) {
        self.fileURL = directory.appendingPathComponent("outbox.json")
        self.placesURL = directory.appendingPathComponent("places.json")
        self.maxItems = maxItems
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        if let data = try? Data(contentsOf: fileURL),
           let decoded = try? JSONDecoder().decode([OutboxItem].self, from: data) {
            self.items = decoded
        }
        if let data = try? Data(contentsOf: placesURL),
           let decoded = try? JSONDecoder().decode([String: LocalPlace].self, from: data) {
            self.places = decoded
        }
    }

    public func enqueue(_ item: OutboxItem) {
        items.removeAll { $0.key == item.key }
        items.append(item)
        if items.count > maxItems {
            items = Array(items.suffix(maxItems))
        }
        persistItems()
    }

    public func enqueueJSON<T: Encodable>(key: String, method: String = "POST", path: String, payload: T) {
        let data = try? JSONEncoder().encode(payload)
        enqueue(OutboxItem(key: key, method: method, path: path, body: data))
    }

    public func pending() -> [OutboxItem] {
        items.sorted { $0.queuedAt < $1.queuedAt }
    }

    public func count() -> Int {
        items.count
    }

    public func clearAll() {
        items.removeAll()
        persistItems()
    }

    /// Replays queued mutations in chronological order using `deliver`.
    /// Returns the number of mutations delivered to the server.
    public func flush(deliver: @Sendable (OutboxItem) async -> OutboxDeliveryResult) async -> Int {
        guard !isFlushing else { return 0 }
        isFlushing = true
        defer { isFlushing = false }

        let snapshot = pending()
        guard !snapshot.isEmpty else { return 0 }

        var delivered = 0
        for entry in snapshot {
            let outcome = await deliver(entry)
            switch outcome {
            case .delivered:
                delivered += 1
                removeIfUnchanged(entry)
            case .dropPermanent:
                removeIfUnchanged(entry)
            case .retryLater:
                persistItems()
                return delivered
            }
        }
        persistItems()
        return delivered
    }

    // MARK: - Local reading places

    public func savePlace(chapterID: Int, fraction: Double, anchor: String?) {
        places[String(chapterID)] = LocalPlace(fraction: fraction, anchor: anchor)
        persistPlaces()
    }

    public func loadPlace(chapterID: Int) -> LocalPlace? {
        places[String(chapterID)]
    }

    private func removeIfUnchanged(_ entry: OutboxItem) {
        items.removeAll { $0.key == entry.key && $0.queuedAt == entry.queuedAt }
    }

    private func persistItems() {
        guard let data = try? JSONEncoder().encode(items) else { return }
        try? data.write(to: fileURL, options: .atomic)
    }

    private func persistPlaces() {
        guard let data = try? JSONEncoder().encode(places) else { return }
        try? data.write(to: placesURL, options: .atomic)
    }
}
