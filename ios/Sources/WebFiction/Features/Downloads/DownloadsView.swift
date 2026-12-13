#if canImport(SwiftUI)
import SwiftUI
import WebFictionCore

struct DownloadsView: View {
    @Environment(AppState.self) private var app
    @Environment(\.colorScheme) private var scheme

    @State private var outboxItems: [OutboxItem] = []
    @State private var syncingOutbox: Bool = false
    @State private var showClearConfirm: Bool = false

    var body: some View {
        NavigationStack {
            List {
                // Offline sync outbox
                Section("Sync outbox") {
                    HStack {
                        VStack(alignment: .leading, spacing: 3) {
                            Text(outboxItems.isEmpty ? "All caught up" : "\(outboxItems.count) pending offline updates")
                                .font(.subheadline.weight(.semibold))
                            Text(app.isOnline ? "Connected to server" : "Offline — will sync automatically when reconnected")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                        Spacer()
                        if !outboxItems.isEmpty {
                            Button(syncingOutbox ? "Syncing…" : "Sync now") {
                                Task { await syncNow() }
                            }
                            .buttonStyle(.borderedProminent)
                            .disabled(syncingOutbox || !app.isOnline)
                        }
                    }

                    ForEach(outboxItems) { entry in
                        HStack {
                            Text(entry.key)
                                .font(.caption.monospaced())
                            Spacer()
                            Text(entry.path)
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                        }
                    }
                }

                // Active downloads
                let active = app.downloads.activeTasks.values.sorted { $0.workTitle < $1.workTitle }
                if !active.isEmpty {
                    Section("Downloading now") {
                        ForEach(active) { item in
                            VStack(alignment: .leading, spacing: 6) {
                                HStack {
                                    Text(item.workTitle).font(.subheadline.weight(.semibold))
                                    Spacer()
                                    Text("\(item.completed)/\(item.total)")
                                        .font(.caption.monospacedDigit())
                                        .foregroundStyle(.secondary)
                                    Button("Cancel", role: .destructive) {
                                        app.downloads.cancelDownload(workID: item.id)
                                    }
                                    .font(.caption)
                                }
                                ProgressView(value: item.progress)
                                Text(item.currentTitle)
                                    .font(.caption2)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                            }
                            .padding(.vertical, 2)
                        }
                    }
                }

                // On-device storage
                Section("On-device reading cache") {
                    HStack {
                        Text("Cached chapters")
                        Spacer()
                        Text("\(app.downloads.cachedChapterIDs.count)")
                            .monospacedDigit()
                            .foregroundStyle(.secondary)
                    }
                    HStack {
                        Text("Disk space used")
                        Spacer()
                        Text(app.downloads.totalCacheSize)
                            .monospacedDigit()
                            .foregroundStyle(.secondary)
                    }
                    Button(role: .destructive) {
                        showClearConfirm = true
                    } label: {
                        Label("Clear on-device cache", systemImage: "trash")
                    }
                    .disabled(app.downloads.cachedChapterIDs.isEmpty)
                }
            }
            .navigationTitle("Offline")
            .refreshable { await refresh() }
            .task { await refresh() }
            .onChange(of: app.pendingOutboxCount) { _, _ in Task { await refresh() } }
            .confirmationDialog(
                "Clear all cached chapters and comic pages on this device?",
                isPresented: $showClearConfirm,
                titleVisibility: .visible
            ) {
                Button("Clear cache", role: .destructive) {
                    Task {
                        await app.downloads.clearCache()
                        app.showToast("On-device cache cleared")
                    }
                }
                Button("Cancel", role: .cancel) {}
            }
        }
    }

    private func refresh() async {
        await app.downloads.refreshCacheStats()
        outboxItems = await app.outbox.pending()
    }

    private func syncNow() async {
        syncingOutbox = true
        defer { syncingOutbox = false }
        await app.flushOutbox(announce: true)
        outboxItems = await app.outbox.pending()
    }
}
#endif
