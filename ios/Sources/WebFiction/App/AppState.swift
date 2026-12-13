#if canImport(SwiftUI) && canImport(Network)
import Foundation
import Network
import SwiftUI
import WebFictionCore

/// Toast message with optional Undo action (shown at the bottom of the app).
struct AppToast: Identifiable, Sendable {
    let id = UUID()
    let message: String
    let isError: Bool
    let undoLabel: String?
    let undoAction: (@MainActor @Sendable () async -> Void)?
}

/// Root observable application state shared across every tab and reader.
/// Owns auth, `/api/v2` client, live SSE sync, network reachability,
/// durable offline outbox, on-device cache, download manager, and undo toasts.
@MainActor
@Observable
final class AppState {
    let client: WFPClient
    let cache: LocalCache
    let outbox: OfflineOutbox
    let downloads: DownloadManager
    let readerSettings: ReaderSettings

    var isLoggedIn: Bool = false
    var username: String = ""
    var serverURLString: String {
        didSet {
            UserDefaults.standard.set(serverURLString, forKey: "server_url")
            if let url = URL(string: serverURLString.trimmingCharacters(in: .whitespacesAndNewlines)),
               let scheme = url.scheme, (scheme == "http" || scheme == "https"),
               url.host != nil {
                client.baseURL = url
            }
        }
    }

    var colorSchemePref: AppColorSchemePref {
        didSet { UserDefaults.standard.set(colorSchemePref.rawValue, forKey: "app_theme_pref") }
    }

    var isOnline: Bool = true
    var unreadInboxCount: Int = 0
    var droppedWorksCount: Int = 0
    var pendingOutboxCount: Int = 0
    var sseConnected: Bool = false
    /// Incremented whenever SSE reports a server change so Inbox/Library refresh smoothly.
    var dataRevision: Int = 0

    var activeToast: AppToast?
    private var toastDismissTask: Task<Void, Never>?
    private var sseTask: Task<Void, Never>?
    private var lastEventID: String?
    private let monitor = NWPathMonitor()
    private let monitorQueue = DispatchQueue(label: "dev.demonstrated.webfiction.net")

    init() {
        let savedURL = UserDefaults.standard.string(forKey: "server_url") ?? "https://wp.demonstrated.dev"
        let baseURL = URL(string: savedURL) ?? URL(string: "https://wp.demonstrated.dev")!
        let savedToken = KeychainHelper.shared.read(key: "api_token")

        let cachesRoot = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("WebFictionCache", isDirectory: true)
        let appSupportRoot = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("WebFictionOutbox", isDirectory: true)

        let client = WFPClient(baseURL: baseURL, token: savedToken)
        let cache = LocalCache(directory: cachesRoot)
        let outbox = OfflineOutbox(directory: appSupportRoot)

        self.client = client
        self.cache = cache
        self.outbox = outbox
        self.downloads = DownloadManager(client: client, cache: cache)
        self.readerSettings = ReaderSettings()
        self.serverURLString = savedURL
        self.colorSchemePref = AppColorSchemePref(rawValue: UserDefaults.standard.string(forKey: "app_theme_pref") ?? "auto") ?? .auto
        self.isLoggedIn = (savedToken != nil && !(savedToken ?? "").isEmpty)

        startNetworkMonitor()
    }

    // MARK: - Lifecycle & Reachability

    private func startNetworkMonitor() {
        monitor.pathUpdateHandler = { [weak self] path in
            let online = path.status == .satisfied
            Task { @MainActor [weak self] in
                guard let self else { return }
                let wasOffline = !self.isOnline
                self.isOnline = online
                if online && wasOffline && self.isLoggedIn {
                    await self.flushOutbox(announce: true)
                    await self.refreshTotals()
                    self.startEventStream()
                }
            }
        }
        monitor.start(queue: monitorQueue)
    }

    func onAppLaunchOrForeground() async {
        await downloads.refreshCacheStats()
        pendingOutboxCount = await outbox.count()
        guard isLoggedIn else { return }
        await flushOutbox(announce: true)
        await refreshTotals()
        await refreshMe()
        startEventStream()
    }

    // MARK: - Auth

    func login(serverURL: String, username: String, password: String) async throws {
        let trimmed = serverURL.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let url = URL(string: trimmed), let scheme = url.scheme,
              (scheme == "http" || scheme == "https"), url.host != nil else {
            throw APIError.invalidURL
        }
        serverURLString = trimmed
        client.baseURL = url
        let res = try await client.login(
            username: username.trimmingCharacters(in: .whitespacesAndNewlines),
            password: password,
            deviceID: KeychainHelper.shared.deviceID()
        )
        KeychainHelper.shared.save(key: "api_token", value: res.token)
        self.username = res.username
        self.isLoggedIn = true
        await onAppLaunchOrForeground()
    }

    func loginWithToken(serverURL: String, token: String) async throws {
        let trimmedURL = serverURL.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedTok = token.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let url = URL(string: trimmedURL), let scheme = url.scheme,
              (scheme == "http" || scheme == "https"), url.host != nil else {
            throw APIError.invalidURL
        }
        guard !trimmedTok.isEmpty else { throw APIError.unauthorized }
        serverURLString = trimmedURL
        client.baseURL = url
        client.token = trimmedTok
        let me = try await client.me()
        KeychainHelper.shared.save(key: "api_token", value: trimmedTok)
        self.username = me.user?.username ?? me.username ?? ""
        self.isLoggedIn = true
        await onAppLaunchOrForeground()
    }

    func logout() {
        stopEventStream()
        KeychainHelper.shared.delete(key: "api_token")
        client.token = nil
        isLoggedIn = false
        username = ""
        unreadInboxCount = 0
        droppedWorksCount = 0
    }

    // MARK: - Totals & Live SSE Sync

    func refreshMe() async {
        if let res = try? await client.me() {
            username = res.user?.username ?? res.username ?? username
        }
    }

    func refreshTotals() async {
        do {
            let res = try await client.libraryTotals()
            unreadInboxCount = res.totals.newUnread
            droppedWorksCount = res.dropped
        } catch APIError.unauthorized {
            logout()
        } catch {
            // Keep last known counts while offline.
        }
    }

    func startEventStream() {
        guard isLoggedIn else { return }
        sseTask?.cancel()
        sseTask = Task { [weak self] in
            guard let self else { return }
            var backoffSeconds: UInt64 = 2
            while !Task.isCancelled && self.isLoggedIn {
                if !self.isOnline {
                    self.sseConnected = false
                    try? await Task.sleep(nanoseconds: 3_000_000_000)
                    continue
                }
                do {
                    let stream = self.client.streamSSE(
                        path: "/api/v2/events",
                        lastEventID: self.lastEventID
                    )
                    self.sseConnected = true
                    backoffSeconds = 2
                    for try await frame in stream {
                        if Task.isCancelled { break }
                        if let id = frame.id, !id.isEmpty {
                            self.lastEventID = id
                        }
                        if ["chapters_added", "library_changed", "progress_changed", "sync_changed"].contains(frame.event) {
                            self.dataRevision += 1
                            await self.refreshTotals()
                        }
                    }
                } catch APIError.unauthorized {
                    self.sseConnected = false
                    self.logout()
                    return
                } catch {
                    self.sseConnected = false
                }
                try? await Task.sleep(nanoseconds: backoffSeconds * 1_000_000_000)
                backoffSeconds = min(30, backoffSeconds * 2)
            }
            self.sseConnected = false
        }
    }

    func stopEventStream() {
        sseTask?.cancel()
        sseTask = nil
        sseConnected = false
    }

    // MARK: - Offline Outbox & Sync-Safe Mutations

    func flushOutbox(announce: Bool) async {
        let synced = await outbox.flush { [client] item in
            await client.deliverOutboxItem(item)
        }
        pendingOutboxCount = await outbox.count()
        if synced > 0 {
            dataRevision += 1
            await refreshTotals()
            if announce {
                showToast("Synced \(synced) offline \(synced == 1 ? "update" : "updates")")
            }
        }
    }

    func saveProgress(chapterID: Int, progress: Double, anchor: String? = nil) async {
        let clamped = min(max(progress, 0), 0.99)
        await outbox.savePlace(chapterID: chapterID, fraction: clamped, anchor: anchor)
        do {
            _ = try await client.setProgress(chapterID: chapterID, progress: clamped, anchor: anchor)
        } catch let err as APIError where err.isOfflineLike {
            struct Payload: Encodable { let progress: Double; let anchor: String? }
            await outbox.enqueueJSON(
                key: "progress:\(chapterID)",
                path: "/api/v2/chapters/\(chapterID)/progress",
                payload: Payload(progress: clamped, anchor: anchor)
            )
            pendingOutboxCount = await outbox.count()
        } catch {
            // Non-network errors are retried on the next scroll pause.
        }
    }

    func setChapterRead(chapterID: Int, read: Bool, title: String? = nil) async {
        do {
            if read {
                try await client.markRead(chapterID: chapterID)
            } else {
                try await client.markUnread(chapterID: chapterID)
            }
            dataRevision += 1
            await refreshTotals()
            let label = title.map { read ? "Marked read — \($0)" : "Marked unread — \($0)" }
                ?? (read ? "Marked read" : "Marked unread")
            showToast(label, undoLabel: "Undo") { [weak self] in
                await self?.setChapterRead(chapterID: chapterID, read: !read, title: title)
            }
        } catch let err as APIError where err.isOfflineLike {
            struct Empty: Encodable {}
            await outbox.enqueueJSON(
                key: "read:\(chapterID)",
                path: read ? "/api/v2/chapters/\(chapterID)/read" : "/api/v2/chapters/\(chapterID)/unread",
                payload: Empty()
            )
            pendingOutboxCount = await outbox.count()
            showToast(read ? "Marked read offline (queued)" : "Marked unread offline (queued)")
        } catch {
            showToast(error.localizedDescription, isError: true)
        }
    }

    /// Quick drop a work while preserving reading status & all downloads, with Undo.
    func dropWork(id: Int, title: String) async -> Bool {
        do {
            _ = try await client.dropWork(id: id)
            dataRevision += 1
            await refreshTotals()
            showToast("Dropped — \(title) (progress & downloads kept)", undoLabel: "Undo") { [weak self] in
                _ = await self?.restoreWork(id: id, title: title, offerUndo: false)
            }
            return true
        } catch let err as APIError where err.isOfflineLike {
            struct Empty: Encodable {}
            await outbox.enqueueJSON(key: "drop:\(id)", path: "/api/v2/works/\(id)/drop", payload: Empty())
            pendingOutboxCount = await outbox.count()
            showToast("Dropped offline — \(title) (will sync on reconnect)")
            return true
        } catch {
            showToast(error.localizedDescription, isError: true)
            return false
        }
    }

    /// Restore a dropped work back to the shelves and check for updates at once.
    @discardableResult
    func restoreWork(id: Int, title: String, offerUndo: Bool = true) async -> Bool {
        do {
            _ = try await client.restoreWork(id: id)
            dataRevision += 1
            await refreshTotals()
            if offerUndo {
                showToast("Restored — \(title)", undoLabel: "Undo") { [weak self] in
                    _ = await self?.dropWork(id: id, title: title)
                }
            } else {
                showToast("Restored — \(title)")
            }
            return true
        } catch let err as APIError where err.isOfflineLike {
            struct Empty: Encodable {}
            await outbox.enqueueJSON(key: "drop:\(id)", path: "/api/v2/works/\(id)/restore", payload: Empty())
            pendingOutboxCount = await outbox.count()
            showToast("Restored offline — \(title) (will sync on reconnect)")
            return true
        } catch {
            showToast(error.localizedDescription, isError: true)
            return false
        }
    }

    // MARK: - Toast

    func showToast(
        _ message: String,
        isError: Bool = false,
        undoLabel: String? = nil,
        undoAction: (@MainActor @Sendable () async -> Void)? = nil
    ) {
        toastDismissTask?.cancel()
        activeToast = AppToast(message: message, isError: isError, undoLabel: undoLabel, undoAction: undoAction)
        let duration: UInt64 = undoAction != nil ? 7_000_000_000 : 3_500_000_000
        toastDismissTask = Task { [weak self] in
            try? await Task.sleep(nanoseconds: duration)
            guard !Task.isCancelled else { return }
            self?.activeToast = nil
        }
    }

    func dismissToast() {
        toastDismissTask?.cancel()
        activeToast = nil
    }
}
#endif
