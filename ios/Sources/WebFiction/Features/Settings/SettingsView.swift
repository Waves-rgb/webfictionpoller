#if canImport(SwiftUI)
import SwiftUI
import WebFictionCore

struct SettingsView: View {
    @Environment(AppState.self) private var app
    @StateObject private var tts = TTSManager.shared

    @State private var syncAccounts: [SyncAccountDto] = []
    @State private var engines: [EngineHealthDto] = []
    @State private var jobs: [JobViewDto] = []
    @State private var tokens: [TokenDto] = []
    @State private var showVoicePicker: Bool = false
    @State private var showIssueToken: Bool = false
    @State private var newTokenLabel: String = ""
    @State private var issuedTokenSecret: String?
    @State private var showLogoutConfirm: Bool = false

    var body: some View {
        NavigationStack {
            List {
                // Account & connection
                Section("Server & Account") {
                    HStack {
                        Text("Server")
                        Spacer()
                        Text(app.serverURLString)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                    HStack {
                        Text("Signed in as")
                        Spacer()
                        Text(app.username.isEmpty ? "Authenticated" : app.username)
                            .foregroundStyle(.secondary)
                    }
                    HStack {
                        Text("Live events (SSE)")
                        Spacer()
                        Text(app.sseConnected ? "Connected" : (app.isOnline ? "Reconnecting…" : "Offline"))
                            .font(.caption)
                            .foregroundStyle(app.sseConnected ? WeeklyIssuePalette.okGreen : .secondary)
                    }
                }

                // Appearance
                Section("Appearance") {
                    Picker("App theme", selection: Binding(
                        get: { app.colorSchemePref },
                        set: { app.colorSchemePref = $0 }
                    )) {
                        ForEach(AppColorSchemePref.allCases, id: \.self) { pref in
                            Text(pref.label).tag(pref)
                        }
                    }
                    .pickerStyle(.segmented)

                    Picker("Comic mode", selection: Binding(
                        get: { app.readerSettings.comicMode },
                        set: { app.readerSettings.comicMode = $0 }
                    )) {
                        ForEach(ComicReadingMode.allCases, id: \.self) { m in
                            Text(m.label).tag(m)
                        }
                    }
                }

                // Audiobook / TTS defaults
                Section("Audiobook (TTS)") {
                    Button {
                        showVoicePicker = true
                    } label: {
                        HStack {
                            Text("Voice").foregroundStyle(.primary)
                            Spacer()
                            Text(tts.currentVoice()?.name ?? "System Default")
                                .foregroundStyle(.secondary)
                        }
                    }
                    HStack {
                        Text("Speed")
                        Slider(value: Binding(get: { Double(tts.rate) }, set: { tts.rate = Float($0) }), in: 0.5...3.0, step: 0.1)
                        Text(String(format: "%.1fx", tts.rate)).monospacedDigit().frame(width: 38)
                    }
                    Toggle("Auto-continue next chapter", isOn: $tts.autoContinue)
                }

                // atsu.moe Account Sync
                Section("atsu.moe Sync") {
                    if syncAccounts.isEmpty {
                        Text("No atsu.moe sync accounts configured on the server yet. Connect one from /sync on the web UI.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    } else {
                        ForEach(syncAccounts) { acct in
                            VStack(alignment: .leading, spacing: 6) {
                                HStack {
                                    SourceSquare(provider: acct.provider)
                                    Text(acct.label.isEmpty ? acct.provider : acct.label)
                                        .font(.subheadline.weight(.semibold))
                                    Spacer()
                                    Text(acct.status)
                                        .font(.caption)
                                        .foregroundStyle(acct.status == "connected" ? WeeklyIssuePalette.okGreen : WeeklyIssuePalette.degraded)
                                }
                                HStack {
                                    Text("Mode: \(acct.mode)")
                                    if let synced = acct.lastSyncAt {
                                        Text("· \(DateFormatting.relative(synced))")
                                    }
                                }
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                                if !acct.lastError.isEmpty {
                                    Text(acct.lastError).font(.caption2).foregroundStyle(WeeklyIssuePalette.vermilion)
                                }
                                HStack(spacing: 12) {
                                    Button("Sync now") {
                                        Task { await triggerSync(acct.id) }
                                    }
                                    .buttonStyle(.bordered)
                                    .font(.caption)
                                    Button("Disconnect", role: .destructive) {
                                        Task { await disconnectSync(acct.id) }
                                    }
                                    .buttonStyle(.bordered)
                                    .font(.caption)
                                }
                            }
                            .padding(.vertical, 4)
                        }
                    }
                }

                // Engines & Polling
                Section("Engines") {
                    Button {
                        Task { await pollAll() }
                    } label: {
                        Label("Check all sources now", systemImage: "arrow.clockwise")
                    }
                    .disabled(!app.isOnline)

                    ForEach(engines) { eng in
                        HStack {
                            SourceSquare(provider: eng.provider)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(ProviderInfo.of(eng.provider).label)
                                    .font(.subheadline)
                                Text("\(eng.healthy) ok · \(eng.failing) failing · \(eng.throttled) throttled")
                                    .font(.caption2)
                                    .foregroundStyle(.secondary)
                            }
                            Spacer()
                            Text("\(eng.sources)")
                                .font(.caption.monospacedDigit())
                                .foregroundStyle(.secondary)
                        }
                    }
                }

                // Recent background jobs
                if !jobs.isEmpty {
                    Section("Recent jobs") {
                        ForEach(jobs.prefix(15)) { job in
                            HStack {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text("\(job.kind) · #\(job.id)")
                                        .font(.caption.weight(.semibold))
                                    if let err = job.lastError, !err.isEmpty {
                                        Text(err).font(.caption2).foregroundStyle(WeeklyIssuePalette.vermilion).lineLimit(2)
                                    }
                                }
                                Spacer()
                                Text(job.state)
                                    .font(.caption2.bold())
                                    .foregroundStyle(job.state == "dead" ? WeeklyIssuePalette.vermilion : .secondary)
                            }
                            .contextMenu {
                                if job.state == "dead" {
                                    Button("Retry") { Task { await retryJob(job.id) } }
                                }
                                if job.state == "queued" {
                                    Button("Cancel", role: .destructive) { Task { await cancelJob(job.id) } }
                                }
                            }
                        }
                    }
                }

                // API Tokens
                Section("API Tokens") {
                    ForEach(tokens) { tok in
                        HStack {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(tok.label.isEmpty ? tok.prefix : tok.label)
                                    .font(.subheadline)
                                Text("\(tok.prefix)… · created \(DateFormatting.relative(tok.createdAt))")
                                    .font(.caption2)
                                    .foregroundStyle(.secondary)
                            }
                            Spacer()
                        }
                        .swipeActions {
                            Button("Revoke", role: .destructive) {
                                Task { await revokeToken(tok) }
                            }
                        }
                    }

                    Button {
                        newTokenLabel = ""
                        showIssueToken = true
                    } label: {
                        Label("Issue new API token", systemImage: "key")
                    }
                }

                // Sign out
                Section {
                    Button("Sign out", role: .destructive) {
                        showLogoutConfirm = true
                    }
                }
            }
            .navigationTitle("Settings")
            .refreshable { await loadAdmin() }
            .task { await loadAdmin() }
            .sheet(isPresented: $showVoicePicker) {
                NavigationStack { VoicePickerView(tts: tts) }
            }
            .alert("Issue API token", isPresented: $showIssueToken) {
                TextField("Label (e.g. iPad)", text: $newTokenLabel)
                Button("Create") { Task { await issueToken() } }
                Button("Cancel", role: .cancel) {}
            }
            .alert("New API Token (shown once)", isPresented: Binding(
                get: { issuedTokenSecret != nil },
                set: { if !$0 { issuedTokenSecret = nil } }
            )) {
                Button("Copy") {
                    if let s = issuedTokenSecret { UIPasteboard.general.string = s }
                    issuedTokenSecret = nil
                }
                Button("Done", role: .cancel) { issuedTokenSecret = nil }
            } message: {
                Text(issuedTokenSecret ?? "")
            }
            .confirmationDialog("Sign out of webfictionpoller?", isPresented: $showLogoutConfirm, titleVisibility: .visible) {
                Button("Sign out", role: .destructive) { app.logout() }
                Button("Cancel", role: .cancel) {}
            }
        }
    }

    private func loadAdmin() async {
        async let s = app.client.syncAccounts()
        async let e = app.client.adminEngines()
        async let j = app.client.adminJobs(limit: 20)
        async let t = app.client.listTokens()
        syncAccounts = (try? await s) ?? syncAccounts
        engines = (try? await e) ?? engines
        jobs = (try? await j) ?? jobs
        tokens = (try? await t) ?? tokens
    }

    private func pollAll() async {
        do { try await app.client.pollAll(); app.showToast("Checking all sources now") }
        catch { app.showToast(error.localizedDescription, isError: true) }
    }

    private func triggerSync(_ id: Int) async {
        do { try await app.client.triggerAtsuSync(accountID: id); app.showToast("atsu.moe sync triggered"); await loadAdmin() }
        catch { app.showToast(error.localizedDescription, isError: true) }
    }

    private func disconnectSync(_ id: Int) async {
        do { try await app.client.disconnectAtsu(accountID: id); app.showToast("atsu.moe account disconnected"); await loadAdmin() }
        catch { app.showToast(error.localizedDescription, isError: true) }
    }

    private func retryJob(_ id: Int) async {
        do { try await app.client.retryJob(id: id); app.showToast("Job queued again"); await loadAdmin() }
        catch { app.showToast(error.localizedDescription, isError: true) }
    }

    private func cancelJob(_ id: Int) async {
        do { try await app.client.cancelJob(id: id); app.showToast("Job cancelled"); await loadAdmin() }
        catch { app.showToast(error.localizedDescription, isError: true) }
    }

    private func issueToken() async {
        let label = newTokenLabel.trimmingCharacters(in: .whitespacesAndNewlines)
        do {
            let res = try await app.client.issueToken(label: label.isEmpty ? "iOS" : label, deviceID: KeychainHelper.shared.deviceID())
            issuedTokenSecret = res.token
            await loadAdmin()
        } catch {
            app.showToast(error.localizedDescription, isError: true)
        }
    }

    private func revokeToken(_ tok: TokenDto) async {
        do {
            try await app.client.revokeToken(id: tok.id)
            tokens.removeAll { $0.id == tok.id }
            app.showToast("Token revoked", undoLabel: "Undo") { [weak app] in
                try? await app?.client.restoreToken(id: tok.id)
            }
        } catch {
            app.showToast(error.localizedDescription, isError: true)
        }
    }
}
#endif
