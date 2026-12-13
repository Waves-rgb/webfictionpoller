import Foundation
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

// MARK: - API Errors

public enum APIError: Error, LocalizedError, Sendable, Equatable {
    case invalidURL
    case invalidResponse
    case unauthorized
    case premium
    case offline(String)
    case server(status: Int, code: String, message: String)

    public var isOfflineLike: Bool {
        switch self {
        case .offline: true
        case .server(let status, _, _): status == 503 || status == 502 || status == 504
        default: false
        }
    }

    public var errorDescription: String? {
        switch self {
        case .invalidURL: "Invalid server URL."
        case .invalidResponse: "Unexpected server response."
        case .unauthorized: "Session expired — please sign in again."
        case .premium: "This chapter is paywalled at the source."
        case .offline(let detail): detail.isEmpty ? "Unable to reach the server." : detail
        case .server(_, _, let message): message
        }
    }
}

private struct V2ErrorEnvelope: Decodable {
    struct Inner: Decodable {
        let code: String?
        let message: String?
    }
    let error: Inner?
    let code: String?
    let detail: String?
}

// MARK: - URL Construction

public enum APIRequestBuilder {
    public static func buildURL(baseURL: URL, path: String, queryItems: [URLQueryItem] = []) throws -> URL {
        guard var components = URLComponents(url: baseURL, resolvingAgainstBaseURL: false) else {
            throw APIError.invalidURL
        }
        let basePath = components.path.hasSuffix("/") ? String(components.path.dropLast()) : components.path
        let cleanPath = path.hasPrefix("/") ? path : "/" + path
        components.path = basePath + cleanPath
        if !queryItems.isEmpty {
            components.queryItems = queryItems
        }
        guard let url = components.url else {
            throw APIError.invalidURL
        }
        return url
    }
}

// MARK: - Complete /api/v2 Client

/// Thread-safe async client for webfictionpoller's `/api/v2` JSON & SSE API
/// (plus `/api/v1/auth/login` for bearer token issuance).
public final class WFPClient: @unchecked Sendable {
    private let lock = NSLock()
    private var _baseURL: URL
    private var _token: String?

    private let session: URLSession
    private let longSession: URLSession

    public init(baseURL: URL, token: String? = nil) {
        self._baseURL = baseURL
        self._token = token

        let standard = URLSessionConfiguration.default
        standard.timeoutIntervalForRequest = 30
        #if !canImport(FoundationNetworking)
        standard.waitsForConnectivity = false
        #endif
        self.session = URLSession(configuration: standard)

        let extended = URLSessionConfiguration.default
        extended.timeoutIntervalForRequest = 120
        #if !canImport(FoundationNetworking)
        extended.waitsForConnectivity = false
        #endif
        self.longSession = URLSession(configuration: extended)
    }

    public var baseURL: URL {
        get { lock.withLock { _baseURL } }
        set { lock.withLock { _baseURL = newValue } }
    }

    public var token: String? {
        get { lock.withLock { _token } }
        set { lock.withLock { _token = newValue } }
    }

    public var isLoggedIn: Bool {
        guard let t = token else { return false }
        return !t.isEmpty
    }

    // MARK: - Low-level HTTP

    public func sendRaw(
        path: String,
        method: String = "GET",
        body: Data? = nil,
        queryItems: [URLQueryItem] = [],
        extraHeaders: [String: String] = [:],
        longTimeout: Bool = false
    ) async throws -> (Data, HTTPURLResponse) {
        let url = try APIRequestBuilder.buildURL(baseURL: baseURL, path: path, queryItems: queryItems)
        var req = URLRequest(url: url)
        req.httpMethod = method
        req.setValue("application/json", forHTTPHeaderField: "Accept")
        if let tok = token, !tok.isEmpty {
            req.setValue("Bearer \(tok)", forHTTPHeaderField: "Authorization")
        }
        if let body {
            req.setValue("application/json", forHTTPHeaderField: "Content-Type")
            req.httpBody = body
        }
        for (k, v) in extraHeaders {
            req.setValue(v, forHTTPHeaderField: k)
        }
        let targetSession = longTimeout ? longSession : session
        let data: Data
        let response: URLResponse
        do {
            (data, response) = try await targetSession.data(for: req)
        } catch {
            throw APIError.offline(error.localizedDescription)
        }
        guard let http = response as? HTTPURLResponse else {
            throw APIError.invalidResponse
        }
        if http.statusCode == 401 { throw APIError.unauthorized }
        if http.statusCode == 402 { throw APIError.premium }
        guard (200...299).contains(http.statusCode) else {
            let parsed = try? JSONDecoder().decode(V2ErrorEnvelope.self, from: data)
            let code = parsed?.error?.code ?? parsed?.code ?? "http_\(http.statusCode)"
            let msg = parsed?.error?.message ?? parsed?.detail ?? HTTPURLResponse.localizedString(forStatusCode: http.statusCode)
            throw APIError.server(status: http.statusCode, code: code, message: msg)
        }
        return (data, http)
    }

    private func request<T: Decodable>(
        _ path: String,
        method: String = "GET",
        queryItems: [URLQueryItem] = [],
        longTimeout: Bool = false
    ) async throws -> T {
        let (data, _) = try await sendRaw(path: path, method: method, body: nil, queryItems: queryItems, longTimeout: longTimeout)
        return try JSONDecoder().decode(T.self, from: data)
    }

    private func request<Body: Encodable, T: Decodable>(
        _ path: String,
        method: String = "POST",
        body: Body,
        queryItems: [URLQueryItem] = [],
        longTimeout: Bool = false
    ) async throws -> T {
        let encoded = try JSONEncoder().encode(body)
        let (data, _) = try await sendRaw(path: path, method: method, body: encoded, queryItems: queryItems, longTimeout: longTimeout)
        return try JSONDecoder().decode(T.self, from: data)
    }

    /// Delivers a queued offline outbox item, mapping HTTP errors to delivery outcomes.
    public func deliverOutboxItem(_ item: OutboxItem) async -> OutboxDeliveryResult {
        do {
            _ = try await sendRaw(path: item.path, method: item.method, body: item.body)
            return .delivered
        } catch let err as APIError {
            switch err {
            case .offline, .unauthorized:
                return .retryLater
            case .server(let status, _, _):
                if status == 403 || status == 429 || status >= 500 {
                    return .retryLater
                }
                return .dropPermanent
            case .invalidURL, .invalidResponse, .premium:
                return .dropPermanent
            }
        } catch {
            return .retryLater
        }
    }

    // MARK: - Auth

    public func login(username: String, password: String, deviceID: String, label: String = "iOS") async throws -> LoginResponse {
        struct Payload: Encodable {
            let username: String
            let password: String
            let label: String
            let device_id: String
        }
        let res: LoginResponse = try await request(
            "/api/v1/auth/login",
            method: "POST",
            body: Payload(username: username, password: password, label: label, device_id: deviceID)
        )
        token = res.token
        return res
    }

    public func me() async throws -> AuthMeResponse {
        try await request("/api/v2/auth/me")
    }

    public func changePassword(current: String, newPassword: String) async throws {
        struct Payload: Encodable { let current: String; let new_password: String }
        let _: OkResponse = try await request("/api/v2/auth/password", method: "POST", body: Payload(current: current, new_password: newPassword))
    }

    // MARK: - Library & Quick Drop

    public func library(
        search: String? = nil,
        status: LibraryStatus? = nil,
        kind: WorkKind? = nil,
        provider: String? = nil,
        pinnedOnly: Bool = false,
        droppedOnly: Bool = false,
        sort: LibrarySort = .recentlyUpdated,
        cursor: String? = nil,
        limit: Int = 50
    ) async throws -> PageEnvelope<LibraryItemDto> {
        var items: [URLQueryItem] = [
            URLQueryItem(name: "sort", value: sort.rawValue),
            URLQueryItem(name: "limit", value: String(limit)),
        ]
        if let q = search?.trimmingCharacters(in: .whitespacesAndNewlines), !q.isEmpty {
            items.append(URLQueryItem(name: "q", value: q))
        }
        if droppedOnly {
            items.append(URLQueryItem(name: "dropped", value: "true"))
        } else if let status {
            items.append(URLQueryItem(name: "status", value: status.rawValue))
        }
        if let kind {
            items.append(URLQueryItem(name: "kind", value: kind.rawValue))
        }
        if let provider, !provider.isEmpty {
            items.append(URLQueryItem(name: "provider", value: provider))
        }
        if pinnedOnly {
            items.append(URLQueryItem(name: "pinned", value: "true"))
        }
        if let cursor, !cursor.isEmpty {
            items.append(URLQueryItem(name: "cursor", value: cursor))
        }
        return try await request("/api/v2/library", queryItems: items)
    }

    public func libraryTotals() async throws -> TotalsResponse {
        try await request("/api/v2/library/totals")
    }

    public func trackWork(url: String, provider: String? = nil, extID: String? = nil, title: String? = nil) async throws -> TrackResponse {
        struct Payload: Encodable {
            let url: String
            let provider: String?
            let ext_id: String?
            let title: String?
        }
        return try await request(
            "/api/v2/library",
            method: "POST",
            body: Payload(url: url, provider: provider, ext_id: extID, title: title)
        )
    }

    public func jobStatus(id: Int) async throws -> JobStatusResponse {
        try await request("/api/v2/jobs/\(id)")
    }

    public func pollAll() async throws {
        struct Empty: Encodable {}
        let _: OkResponse = try await request("/api/v2/poll", method: "POST", body: Empty())
    }

    public func dropWork(id: Int) async throws -> DropResponse {
        struct Empty: Encodable {}
        return try await request("/api/v2/works/\(id)/drop", method: "POST", body: Empty())
    }

    public func restoreWork(id: Int) async throws -> DropResponse {
        struct Empty: Encodable {}
        return try await request("/api/v2/works/\(id)/restore", method: "POST", body: Empty())
    }

    public func deleteWork(id: Int) async throws {
        let _: OkResponse = try await request("/api/v2/works/\(id)", method: "DELETE")
    }

    // MARK: - Work Aggregate & Controls

    public func workAggregate(id: Int) async throws -> WorkAggregate {
        try await request("/api/v2/works/\(id)")
    }

    public func setStatus(workID: Int, status: LibraryStatus) async throws {
        struct Payload: Encodable { let status: String }
        let _: OkResponse = try await request("/api/v2/works/\(workID)/status", method: "POST", body: Payload(status: status.rawValue))
    }

    public func setRating(workID: Int, rating: Double) async throws {
        struct Payload: Encodable { let rating: Double }
        let _: OkResponse = try await request("/api/v2/works/\(workID)/rating", method: "POST", body: Payload(rating: rating))
    }

    public func setPinned(workID: Int, pinned: Bool) async throws {
        struct Payload: Encodable { let pinned: Bool }
        let _: OkResponse = try await request("/api/v2/works/\(workID)/pinned", method: "POST", body: Payload(pinned: pinned))
    }

    public func setNotes(workID: Int, notes: String) async throws {
        struct Payload: Encodable { let notes: String }
        let _: OkResponse = try await request("/api/v2/works/\(workID)/notes", method: "POST", body: Payload(notes: notes))
    }

    public func setArchivePolicy(workID: Int, policy: ArchivePolicy) async throws {
        struct Payload: Encodable { let policy: String }
        let _: OkResponse = try await request("/api/v2/works/\(workID)/archive-policy", method: "POST", body: Payload(policy: policy.rawValue))
    }

    public func archiveNow(workID: Int) async throws {
        struct Empty: Encodable {}
        let _: OkResponse = try await request("/api/v2/works/\(workID)/archive", method: "POST", body: Empty())
    }

    public func readThrough(workID: Int, chapterID: Int) async throws {
        struct Payload: Encodable { let chapter_id: Int }
        let _: OkResponse = try await request("/api/v2/works/\(workID)/read-through", method: "POST", body: Payload(chapter_id: chapterID))
    }

    // MARK: - Sources

    public func addSource(workID: Int, url: String) async throws {
        struct Payload: Encodable { let url: String }
        let _: OkResponse = try await request("/api/v2/works/\(workID)/sources", method: "POST", body: Payload(url: url))
    }

    public func promoteSource(id: Int) async throws {
        struct Empty: Encodable {}
        let _: OkResponse = try await request("/api/v2/sources/\(id)/promote", method: "POST", body: Empty())
    }

    public func enableSource(id: Int) async throws {
        struct Empty: Encodable {}
        let _: OkResponse = try await request("/api/v2/sources/\(id)/enable", method: "POST", body: Empty())
    }

    public func disableSource(id: Int) async throws {
        struct Empty: Encodable {}
        let _: OkResponse = try await request("/api/v2/sources/\(id)/disable", method: "POST", body: Empty())
    }

    public func checkSourceNow(id: Int) async throws {
        struct Empty: Encodable {}
        let _: OkResponse = try await request("/api/v2/sources/\(id)/check-now", method: "POST", body: Empty())
    }

    public func removeSource(id: Int) async throws {
        let _: OkResponse = try await request("/api/v2/sources/\(id)", method: "DELETE")
    }

    // MARK: - Inbox

    public func inbox(
        unreadOnly: Bool = true,
        kind: WorkKind? = nil,
        cursor: String? = nil,
        limit: Int = 60
    ) async throws -> PageEnvelope<InboxItemDto> {
        var items: [URLQueryItem] = [
            URLQueryItem(name: "unread_only", value: unreadOnly ? "true" : "false"),
            URLQueryItem(name: "limit", value: String(limit)),
        ]
        if let kind {
            items.append(URLQueryItem(name: "kind", value: kind.rawValue))
        }
        if let cursor, !cursor.isEmpty {
            items.append(URLQueryItem(name: "cursor", value: cursor))
        }
        return try await request("/api/v2/inbox", queryItems: items)
    }

    // MARK: - Chapters, Progress & Comics

    public func chapter(id: Int) async throws -> ChapterDetailResponse {
        try await request("/api/v2/chapters/\(id)")
    }

    public func chapterContent(id: Int) async throws -> ChapterContentResponse {
        try await request("/api/v2/chapters/\(id)/content", longTimeout: true)
    }

    public func pushChapterCache(chapterID: Int, html: String) async throws {
        struct Payload: Encodable { let html: String }
        let _: OkResponse = try await request("/api/v2/chapters/\(chapterID)/cache", method: "POST", body: Payload(html: html))
    }

    public func markRead(chapterID: Int) async throws {
        struct Empty: Encodable {}
        let _: OkResponse = try await request("/api/v2/chapters/\(chapterID)/read", method: "POST", body: Empty())
    }

    public func markUnread(chapterID: Int) async throws {
        struct Empty: Encodable {}
        let _: OkResponse = try await request("/api/v2/chapters/\(chapterID)/unread", method: "POST", body: Empty())
    }

    public func setProgress(chapterID: Int, progress: Double, anchor: String? = nil) async throws -> ProgressResponse {
        struct Payload: Encodable {
            let progress: Double
            let anchor: String?
        }
        let clamped = min(max(progress, 0), 1)
        let trimmedAnchor = anchor?.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanAnchor = (trimmedAnchor?.isEmpty == false) ? String(trimmedAnchor!.prefix(512)) : nil
        return try await request(
            "/api/v2/chapters/\(chapterID)/progress",
            method: "POST",
            body: Payload(progress: clamped, anchor: cleanAnchor)
        )
    }

    public func pageManifest(chapterID: Int) async throws -> PageManifestResponse {
        try await request("/api/v2/chapters/\(chapterID)/pages")
    }

    public func triggerComicFetch(chapterID: Int) async throws {
        struct Empty: Encodable {}
        let _: OkResponse = try await request("/comic/\(chapterID)/fetch", method: "POST", body: Empty())
    }

    public func fetchBlob(key: String) async throws -> Data {
        let (data, _) = try await sendRaw(
            path: "/img/\(key)",
            method: "GET",
            extraHeaders: ["Accept": "*/*"],
            longTimeout: true
        )
        return data
    }

    public func fetchPageImage(chapterID: Int, index: Int) async throws -> Data {
        let (data, _) = try await sendRaw(
            path: "/api/v2/chapters/\(chapterID)/pages/\(index)",
            method: "GET",
            extraHeaders: ["Accept": "*/*"],
            longTimeout: true
        )
        return data
    }

    // MARK: - Sync & Admin

    public func syncAccounts() async throws -> [SyncAccountDto] {
        let res: SyncAccountsResponse = try await request("/api/v2/sync/accounts")
        return res.accounts
    }

    public func triggerAtsuSync(accountID: Int) async throws {
        struct Empty: Encodable {}
        let _: OkResponse = try await request("/sync/atsu/\(accountID)/sync", method: "POST", body: Empty())
    }

    public func disconnectAtsu(accountID: Int) async throws {
        struct Empty: Encodable {}
        let _: OkResponse = try await request("/sync/atsu/\(accountID)/disconnect", method: "POST", body: Empty())
    }

    public func adminEngines() async throws -> [EngineHealthDto] {
        let res: EnginesHealthResponse = try await request("/api/v2/admin/engines")
        return res.engines
    }

    public func adminJobs(limit: Int = 50) async throws -> [JobViewDto] {
        let res: JobsListResponse = try await request(
            "/api/v2/admin/jobs",
            queryItems: [URLQueryItem(name: "limit", value: String(limit))]
        )
        return res.jobs
    }

    public func retryJob(id: Int) async throws {
        struct Empty: Encodable {}
        let _: OkResponse = try await request("/api/v2/admin/jobs/\(id)/retry", method: "POST", body: Empty())
    }

    public func cancelJob(id: Int) async throws {
        struct Empty: Encodable {}
        let _: OkResponse = try await request("/api/v2/admin/jobs/\(id)/cancel", method: "POST", body: Empty())
    }

    public func listTokens() async throws -> [TokenDto] {
        let res: TokensListResponse = try await request("/api/v2/tokens")
        return res.tokens
    }

    public func issueToken(label: String, deviceID: String) async throws -> IssuedTokenResponse {
        struct Payload: Encodable { let label: String; let device_id: String }
        return try await request("/api/v2/tokens", method: "POST", body: Payload(label: label, device_id: deviceID))
    }

    public func revokeToken(id: Int) async throws {
        let _: OkResponse = try await request("/api/v2/tokens/\(id)", method: "DELETE")
    }

    public func restoreToken(id: Int) async throws {
        struct Empty: Encodable {}
        let _: OkResponse = try await request("/api/v2/tokens/\(id)/restore", method: "POST", body: Empty())
    }

    // MARK: - Streaming SSE (Darwin URLSession.bytes)

    #if !canImport(FoundationNetworking)
    public func streamSSE(
        path: String,
        queryItems: [URLQueryItem] = [],
        lastEventID: String? = nil
    ) -> AsyncThrowingStream<SSEFrame, Error> {
        AsyncThrowingStream { continuation in
            let task = Task {
                do {
                    let url = try APIRequestBuilder.buildURL(baseURL: self.baseURL, path: path, queryItems: queryItems)
                    var req = URLRequest(url: url)
                    req.httpMethod = "GET"
                    req.setValue("text/event-stream", forHTTPHeaderField: "Accept")
                    req.setValue("no-cache", forHTTPHeaderField: "Cache-Control")
                    if let tok = self.token, !tok.isEmpty {
                        req.setValue("Bearer \(tok)", forHTTPHeaderField: "Authorization")
                    }
                    if let lastEventID, !lastEventID.isEmpty {
                        req.setValue(lastEventID, forHTTPHeaderField: "Last-Event-ID")
                    }
                    let config = URLSessionConfiguration.default
                    config.timeoutIntervalForRequest = 300
                    config.timeoutIntervalForResource = 0
                    let sseSession = URLSession(configuration: config)
                    defer { sseSession.invalidateAndCancel() }

                    let (bytes, response) = try await sseSession.bytes(for: req)
                    guard let http = response as? HTTPURLResponse else {
                        throw APIError.invalidResponse
                    }
                    if http.statusCode == 401 { throw APIError.unauthorized }
                    guard (200...299).contains(http.statusCode) else {
                        throw APIError.server(status: http.statusCode, code: "sse_error", message: "Stream failed (HTTP \(http.statusCode))")
                    }
                    var parser = SSEParser()
                    for try await line in bytes.lines {
                        if Task.isCancelled { break }
                        if let frame = parser.feed(line: line) {
                            continuation.yield(frame)
                        }
                    }
                    if let tail = parser.flush() {
                        continuation.yield(tail)
                    }
                    continuation.finish()
                } catch {
                    continuation.finish(throwing: error)
                }
            }
            continuation.onTermination = { _ in task.cancel() }
        }
    }
    #endif
}
