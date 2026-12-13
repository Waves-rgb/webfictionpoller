import Foundation

// MARK: - Core Enums

public enum WorkKind: String, Codable, Sendable, CaseIterable, Hashable {
    case text
    case comic

    public var label: String {
        switch self {
        case .text: "Prose"
        case .comic: "Comic"
        }
    }
}

public enum LibraryStatus: String, Codable, Sendable, CaseIterable, Hashable {
    case reading
    case caughtUp = "caught_up"
    case planToRead = "plan_to_read"
    case onHold = "on_hold"
    case dropped
    case completed

    public var label: String {
        switch self {
        case .reading: "Reading"
        case .caughtUp: "Caught up"
        case .planToRead: "Plan to read"
        case .onHold: "On hold"
        case .dropped: "Dropped"
        case .completed: "Finished"
        }
    }
}

public enum ArchivePolicy: String, Codable, Sendable, CaseIterable, Hashable {
    case none
    case new
    case all

    public var label: String {
        switch self {
        case .none: "Off"
        case .new: "New chapters"
        case .all: "Every chapter"
        }
    }
}

public enum LibrarySort: String, Codable, Sendable, CaseIterable, Hashable {
    case recentlyUpdated = "recently_updated"
    case recentlyRead = "recently_read"
    case title
    case unread
    case rating

    public var label: String {
        switch self {
        case .recentlyUpdated: "Recently updated"
        case .recentlyRead: "Recently read"
        case .title: "Title A to Z"
        case .unread: "Unread first"
        case .rating: "Rating"
        }
    }
}

public enum SourceHealth: String, Codable, Sendable, Hashable {
    case ok
    case degraded
    case rateLimited = "rate_limited"
    case blocked
    case authRequired = "auth_required"
    case notFound = "not_found"
    case error
    case unknown

    public init(from decoder: Decoder) throws {
        let raw = try decoder.singleValueContainer().decode(String.self)
        self = SourceHealth(rawValue: raw) ?? .unknown
    }
}

public enum PageState: String, Codable, Sendable, Hashable {
    case pending
    case ready
    case error
    case unknown

    public init(from decoder: Decoder) throws {
        let raw = try decoder.singleValueContainer().decode(String.self)
        self = PageState(rawValue: raw) ?? .unknown
    }
}

// MARK: - Provider Display Metadata

public struct ProviderInfo: Sendable {
    public let id: String
    public let label: String
    /// RGB hex matching `ui/src/app.css` source-lead squares.
    public let hex: UInt32

    public static func of(_ provider: String) -> ProviderInfo {
        switch provider {
        case "royalroad": ProviderInfo(id: provider, label: "Royal Road", hex: 0x3D7FE0)
        case "spacebattles": ProviderInfo(id: provider, label: "SpaceBattles", hex: 0x4A9A6B)
        case "sufficientvelocity": ProviderInfo(id: provider, label: "Sufficient Velocity", hex: 0x2F96A8)
        case "questionablequesting": ProviderInfo(id: provider, label: "Questionable Questing", hex: 0x9B6BD6)
        case "ao3": ProviderInfo(id: provider, label: "Archive of Our Own", hex: 0xC94F5E)
        case "fanfictionnet": ProviderInfo(id: provider, label: "FanFiction.net", hex: 0x5B76C8)
        case "noveldex": ProviderInfo(id: provider, label: "NovelDex", hex: 0xD18A3B)
        case "dreamytranslations": ProviderInfo(id: provider, label: "Dreamy Translations", hex: 0xC76B98)
        case "mangadex": ProviderInfo(id: provider, label: "MangaDex", hex: 0xE66B37)
        case "atsu": ProviderInfo(id: provider, label: "atsu.moe", hex: 0xE5484D)
        default:
            ProviderInfo(
                id: provider,
                label: provider.isEmpty ? "Source" : provider.capitalized,
                hex: 0x8F887A
            )
        }
    }
}

// MARK: - Generic JSON Value

public enum JSONValue: Codable, Sendable, Hashable {
    case null
    case bool(Bool)
    case number(Double)
    case string(String)
    case array([JSONValue])
    case object([String: JSONValue])

    public init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        if container.decodeNil() {
            self = .null
        } else if let b = try? container.decode(Bool.self) {
            self = .bool(b)
        } else if let n = try? container.decode(Double.self) {
            self = .number(n)
        } else if let s = try? container.decode(String.self) {
            self = .string(s)
        } else if let a = try? container.decode([JSONValue].self) {
            self = .array(a)
        } else if let o = try? container.decode([String: JSONValue].self) {
            self = .object(o)
        } else {
            self = .null
        }
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        switch self {
        case .null: try container.encodeNil()
        case .bool(let b): try container.encode(b)
        case .number(let n): try container.encode(n)
        case .string(let s): try container.encode(s)
        case .array(let a): try container.encode(a)
        case .object(let o): try container.encode(o)
        }
    }

    public subscript(key: String) -> JSONValue? {
        guard case .object(let map) = self else { return nil }
        return map[key]
    }

    public var boolValue: Bool? {
        if case .bool(let b) = self { return b }
        return nil
    }

    public var stringValue: String? {
        if case .string(let s) = self { return s }
        return nil
    }

    public var intValue: Int? {
        if case .number(let n) = self { return Int(n) }
        return nil
    }
}

// MARK: - Paginated Envelope

public struct PageEnvelope<T: Codable & Sendable>: Codable, Sendable {
    public let items: [T]
    public let nextCursor: String?
    public let hasMore: Bool

    enum CodingKeys: String, CodingKey {
        case items
        case nextCursor = "next_cursor"
        case hasMore = "has_more"
    }
}

// MARK: - Core DTOs (matching crates/wf-web/src/dto.rs)

public struct WorkDto: Codable, Sendable, Identifiable, Hashable {
    public let id: Int
    public let kind: WorkKind
    public let title: String
    public let titleSort: String
    public let author: String
    public let description: String
    public let coverKey: String?
    public let publishStatus: String
    public let startedAt: String?
    public let aliases: [String]
    public let tags: [String]
    public let createdAt: String
    public let updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, kind, title, author, description, aliases, tags
        case titleSort = "title_sort"
        case coverKey = "cover_key"
        case publishStatus = "publish_status"
        case startedAt = "started_at"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }
}

public struct SourceDto: Codable, Sendable, Identifiable, Hashable {
    public let id: Int
    public let workID: Int
    public let provider: String
    public let extID: String
    public let url: String
    public let title: String?
    public let author: String?
    public let coverURL: String
    public let kind: WorkKind
    public let publishStatus: String
    public let isPrimary: Bool
    public let priority: Int
    public let enabled: Bool
    public let health: SourceHealth
    public let lastError: String
    public let lastPolledAt: String?
    public let lastOkAt: String?
    public let lastChangeAt: String?
    public let consecutiveFailures: Int
    public let nextPollAt: String?

    enum CodingKeys: String, CodingKey {
        case id, provider, url, title, author, kind, priority, enabled, health
        case workID = "work_id"
        case extID = "ext_id"
        case coverURL = "cover_url"
        case publishStatus = "publish_status"
        case isPrimary = "is_primary"
        case lastError = "last_error"
        case lastPolledAt = "last_polled_at"
        case lastOkAt = "last_ok_at"
        case lastChangeAt = "last_change_at"
        case consecutiveFailures = "consecutive_failures"
        case nextPollAt = "next_poll_at"
    }
}

public struct CountersDto: Codable, Sendable, Hashable {
    public let chapterCount: Int
    public let unreadCount: Int
    public let newUnreadCount: Int
    public let readCount: Int

    enum CodingKeys: String, CodingKey {
        case chapterCount = "chapter_count"
        case unreadCount = "unread_count"
        case newUnreadCount = "new_unread_count"
        case readCount = "read_count"
    }
}

public struct LibraryDto: Codable, Sendable, Hashable {
    public let workID: Int
    public let status: LibraryStatus
    public let rating: Double
    public let notes: String
    public let archivePolicy: ArchivePolicy
    public let pinned: Bool
    public let addedAt: String
    public let lastReadAt: String?
    public let currentChapterID: Int?
    public let currentProgress: Double
    public let counters: CountersDto
    public let lastUpdateAt: String?
    public let updatedAt: String
    public let droppedAt: String?

    public var isDropped: Bool { droppedAt != nil }

    enum CodingKeys: String, CodingKey {
        case status, rating, notes, pinned, counters
        case workID = "work_id"
        case archivePolicy = "archive_policy"
        case addedAt = "added_at"
        case lastReadAt = "last_read_at"
        case currentChapterID = "current_chapter_id"
        case currentProgress = "current_progress"
        case lastUpdateAt = "last_update_at"
        case updatedAt = "updated_at"
        case droppedAt = "dropped_at"
    }
}

public struct LibraryItemDto: Codable, Sendable, Identifiable, Hashable {
    public let work: WorkDto
    public let library: LibraryDto
    public let source: SourceDto?

    public var id: Int { work.id }
}

public struct ChapterDto: Codable, Sendable, Identifiable, Hashable {
    public let id: Int
    public let sourceID: Int
    public let chKey: String
    public let url: String?
    public let title: String?
    public let chNumber: Double?
    public let volume: String?
    public let publishedAt: String?
    public let wordCount: Int?
    public let pageCount: Int?
    public let ord: Int
    public let progress: Double
    public let progressAt: String?
    public let read: Bool
    public let readAt: String?
    public let progressOrigin: String?
    public let progressAnchor: String?
    public let hasContent: Bool
    public let isBacklog: Bool
    public let firstSeenAt: String
    public let extras: JSONValue?

    public var isPremium: Bool {
        extras?["premium"]?.boolValue ?? false
    }

    public var partLabel: String {
        if let n = chNumber, n.isFinite {
            if n.rounded() == n { return String(Int(n)) }
            return String(format: "%.1f", n)
        }
        return String(ord + 1)
    }

    public var displayTitle: String {
        if let t = title?.trimmingCharacters(in: .whitespacesAndNewlines), !t.isEmpty {
            return t
        }
        return "Part \(partLabel)"
    }

    enum CodingKeys: String, CodingKey {
        case id, url, title, volume, ord, progress, read, extras
        case sourceID = "source_id"
        case chKey = "ch_key"
        case chNumber = "ch_number"
        case publishedAt = "published_at"
        case wordCount = "word_count"
        case pageCount = "page_count"
        case progressAt = "progress_at"
        case readAt = "read_at"
        case progressOrigin = "progress_origin"
        case progressAnchor = "progress_anchor"
        case hasContent = "has_content"
        case isBacklog = "is_backlog"
        case firstSeenAt = "first_seen_at"
    }
}

public struct InboxItemDto: Codable, Sendable, Identifiable, Hashable {
    public let chapterID: Int
    public let sourceID: Int
    public let workID: Int
    public let workTitle: String
    public let kind: WorkKind
    public let provider: String
    public let title: String?
    public let url: String?
    public let chNumber: Double?
    public let volume: String?
    public let publishedAt: String?
    public let ord: Int
    public let read: Bool
    public let wordCount: Int?
    public let pageCount: Int?
    public let firstSeenAt: String

    public var id: Int { chapterID }

    public var partLabel: String {
        if let n = chNumber, n.isFinite {
            if n.rounded() == n { return String(Int(n)) }
            return String(format: "%.1f", n)
        }
        return String(ord + 1)
    }

    public var displayTitle: String {
        if let t = title?.trimmingCharacters(in: .whitespacesAndNewlines), !t.isEmpty {
            return t
        }
        return "Part \(partLabel)"
    }

    enum CodingKeys: String, CodingKey {
        case kind, provider, title, url, volume, ord, read
        case chapterID = "chapter_id"
        case sourceID = "source_id"
        case workID = "work_id"
        case workTitle = "work_title"
        case chNumber = "ch_number"
        case publishedAt = "published_at"
        case wordCount = "word_count"
        case pageCount = "page_count"
        case firstSeenAt = "first_seen_at"
    }
}

public struct PageDto: Codable, Sendable, Identifiable, Hashable {
    public let chapterID: Int
    public let pageIndex: Int
    public let url: String
    public let blobKey: String?
    public let width: Int?
    public let height: Int?
    public let contentType: String
    public let state: PageState

    public var id: Int { pageIndex }

    enum CodingKeys: String, CodingKey {
        case url, width, height, state
        case chapterID = "chapter_id"
        case pageIndex = "page_index"
        case blobKey = "blob_key"
        case contentType = "content_type"
    }
}

// MARK: - Endpoint Responses

public struct StatusCountEntry: Codable, Sendable, Hashable {
    public let status: String
    public let count: Int

    public init(status: String, count: Int) {
        self.status = status
        self.count = count
    }

    public init(from decoder: Decoder) throws {
        var container = try decoder.unkeyedContainer()
        status = try container.decode(String.self)
        count = try container.decode(Int.self)
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.unkeyedContainer()
        try container.encode(status)
        try container.encode(count)
    }
}

public struct TotalsDto: Codable, Sendable, Hashable {
    public let works: Int
    public let unread: Int
    public let newUnread: Int
    public let read: Int
    public let byStatus: [StatusCountEntry]

    enum CodingKeys: String, CodingKey {
        case works, unread, read
        case newUnread = "new_unread"
        case byStatus = "by_status"
    }
}

public struct TotalsResponse: Codable, Sendable, Hashable {
    public let totals: TotalsDto
    public let dropped: Int
}

public struct ChapterListSection: Codable, Sendable, Hashable {
    public let items: [ChapterDto]
    public let total: Int
}

public struct WorkAggregate: Codable, Sendable, Hashable {
    public let work: WorkDto
    public let library: LibraryDto?
    public let sources: [SourceDto]
    public let chapters: ChapterListSection
    public let nextChapterID: Int?
    public let dataVersion: String?

    enum CodingKeys: String, CodingKey {
        case work, library, sources, chapters
        case nextChapterID = "next_chapter_id"
        case dataVersion = "data_version"
    }
}

public struct ChapterDetailResponse: Codable, Sendable {
    public let chapter: ChapterDto
    public let source: SourceDto
}

public struct ChapterContentResponse: Codable, Sendable {
    public let id: Int
    public let html: String?
    public let contentHash: String?
    public let wordCount: Int?
    public let cached: Bool?
    public let url: String?
    public let provider: String?
    public let premium: Bool?

    enum CodingKeys: String, CodingKey {
        case id, html, cached, url, provider, premium
        case contentHash = "content_hash"
        case wordCount = "word_count"
    }
}

public struct PageManifestResponse: Codable, Sendable {
    public let chapterID: Int
    public let pages: [PageDto]

    enum CodingKeys: String, CodingKey {
        case pages
        case chapterID = "chapter_id"
    }
}

public struct TrackResponse: Codable, Sendable {
    public let ok: Bool
    public let jobID: Int?
    public let restored: Bool?
    public let workID: Int?

    enum CodingKeys: String, CodingKey {
        case ok, restored
        case jobID = "job_id"
        case workID = "work_id"
    }
}

public struct DropResponse: Codable, Sendable {
    public let ok: Bool
    public let dropped: Bool
    public let workID: Int

    enum CodingKeys: String, CodingKey {
        case ok, dropped
        case workID = "work_id"
    }
}

public struct ProgressResponse: Codable, Sendable {
    public let ok: Bool
    public let progress: Double
    public let anchor: String?
}

public struct OkResponse: Codable, Sendable {
    public let ok: Bool?
}

public struct JobViewDto: Codable, Sendable, Identifiable, Hashable {
    public let id: Int
    public let kind: String
    public let state: String
    public let attempts: Int?
    public let maxAttempts: Int?
    public let lastError: String?
    public let runAt: String?
    public let createdAt: String?
    public let updatedAt: String?

    enum CodingKeys: String, CodingKey {
        case id, kind, state, attempts
        case maxAttempts = "max_attempts"
        case lastError = "last_error"
        case runAt = "run_at"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }
}

public struct JobStatusResponse: Codable, Sendable {
    public let job: JobViewDto
    public let finished: Bool
}

public struct JobsListResponse: Codable, Sendable {
    public let jobs: [JobViewDto]
}

// MARK: - Auth & Tokens

public struct LoginResponse: Codable, Sendable {
    public let token: String
    public let expiresAt: String?
    public let userID: Int
    public let username: String

    enum CodingKeys: String, CodingKey {
        case token, username
        case expiresAt = "expires_at"
        case userID = "user_id"
    }
}

public struct AuthMeUser: Codable, Sendable {
    public let id: Int
    public let username: String
}

public struct AuthMeResponse: Codable, Sendable {
    public let user: AuthMeUser?
    public let username: String?
}

public struct TokenDto: Codable, Sendable, Identifiable, Hashable {
    public let id: Int
    public let prefix: String
    public let label: String
    public let deviceID: String
    public let createdAt: String
    public let lastUsedAt: String?
    public let expiresAt: String?

    enum CodingKeys: String, CodingKey {
        case id, prefix, label
        case deviceID = "device_id"
        case createdAt = "created_at"
        case lastUsedAt = "last_used_at"
        case expiresAt = "expires_at"
    }
}

public struct TokensListResponse: Codable, Sendable {
    public let tokens: [TokenDto]
}

public struct IssuedTokenResponse: Codable, Sendable {
    public let id: Int?
    public let token: String
    public let prefix: String?
}

// MARK: - Discover / Metasearch

public struct SearchHit: Codable, Sendable, Identifiable, Hashable {
    public let provider: String
    public let extID: String
    public let url: String
    public let title: String
    public let author: String
    public let coverURL: String
    public let kind: String
    public let description: String

    public var id: String { "\(provider):\(extID)" }

    enum CodingKeys: String, CodingKey {
        case provider, url, title, author, kind, description
        case extID = "ext_id"
        case coverURL = "cover_url"
    }
}

public struct CardSource: Codable, Sendable, Identifiable, Hashable {
    public let provider: String
    public let extID: String
    public let url: String

    public var id: String { "\(provider):\(extID)" }

    enum CodingKeys: String, CodingKey {
        case provider, url
        case extID = "ext_id"
    }
}

public struct TrackedCard: Codable, Sendable, Hashable {
    public let workID: Int
    public let by: String

    enum CodingKeys: String, CodingKey {
        case by
        case workID = "work_id"
    }
}

public struct SearchCard: Codable, Sendable, Identifiable, Hashable {
    public let title: String
    public let author: String
    public let coverURL: String
    public let kind: String
    public let sources: [CardSource]
    public let summary: String?
    public let chapterCount: Int?
    public let updatedAt: String?
    public let tracked: TrackedCard?

    public var id: String {
        sources.first?.id ?? "\(title)|\(author)"
    }

    enum CodingKeys: String, CodingKey {
        case title, author, kind, sources, summary, tracked
        case coverURL = "cover_url"
        case chapterCount = "chapter_count"
        case updatedAt = "updated_at"
    }
}

public struct SearchHitsEvent: Codable, Sendable {
    public let provider: String
    public let hits: [SearchHit]
    public let error: String?
}

public struct SearchCardsEvent: Codable, Sendable {
    public let cards: [SearchCard]
}

// MARK: - Sync & Admin

public struct SyncAccountDto: Codable, Sendable, Identifiable, Hashable {
    public let id: Int
    public let provider: String
    public let mode: String
    public let label: String
    public let status: String
    public let lastSyncAt: String?
    public let lastError: String

    enum CodingKeys: String, CodingKey {
        case id, provider, mode, label, status
        case lastSyncAt = "last_sync_at"
        case lastError = "last_error"
    }
}

public struct SyncAccountsResponse: Codable, Sendable {
    public let accounts: [SyncAccountDto]
}

public struct EngineHealthDto: Codable, Sendable, Identifiable, Hashable {
    public let provider: String
    public let sources: Int
    public let healthy: Int
    public let failing: Int
    public let throttled: Int
    public let lastError: String?
    public let lastOkAt: String?

    public var id: String { provider }

    enum CodingKeys: String, CodingKey {
        case provider, sources, healthy, failing, throttled
        case lastError = "last_error"
        case lastOkAt = "last_ok_at"
    }
}

public struct EnginesHealthResponse: Codable, Sendable {
    public let engines: [EngineHealthDto]
}

// MARK: - Live SSE Event

public struct ServerEvent: Codable, Sendable {
    public let seq: Int?
    public let at: String?
    public let kind: String
    public let workID: Int?
    public let sourceID: Int?
    public let chapterID: Int?
    public let data: JSONValue?

    enum CodingKeys: String, CodingKey {
        case seq, at, kind, data
        case workID = "work_id"
        case sourceID = "source_id"
        case chapterID = "chapter_id"
    }
}

// MARK: - Date Formatting Helpers

public enum DateFormatting {
    public static func parseISO(_ iso: String?) -> Date? {
        guard let iso, !iso.isEmpty else { return nil }
        let fractional = ISO8601DateFormatter()
        fractional.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let d = fractional.date(from: iso) { return d }
        let plain = ISO8601DateFormatter()
        plain.formatOptions = [.withInternetDateTime]
        return plain.date(from: iso)
    }

    public static func relative(_ iso: String?, now: Date = Date()) -> String {
        guard let date = parseISO(iso) else { return "" }
        let seconds = max(0, Int(now.timeIntervalSince(date)))
        if seconds < 60 { return "just now" }
        let minutes = seconds / 60
        if minutes < 60 { return "\(minutes)m ago" }
        let hours = seconds / 3600
        if hours < 48 { return "\(hours)h ago" }
        let days = seconds / 86_400
        if days < 7 { return "\(days)d ago" }
        let weeks = days / 7
        return weeks == 1 ? "1w ago" : "\(weeks)w ago"
    }

    public static func dayBucket(_ iso: String?, now: Date = Date(), calendar: Calendar = .current) -> String {
        guard let date = parseISO(iso) else { return "Earlier" }
        if calendar.isDateInToday(date) { return "Today" }
        if calendar.isDateInYesterday(date) { return "Yesterday" }
        let days = calendar.dateComponents([.day], from: calendar.startOfDay(for: date), to: calendar.startOfDay(for: now)).day ?? 99
        if days >= 0 && days < 7 {
            let fmt = DateFormatter()
            fmt.calendar = calendar
            fmt.dateFormat = "EEEE"
            return fmt.string(from: date)
        }
        return "Earlier"
    }
}
