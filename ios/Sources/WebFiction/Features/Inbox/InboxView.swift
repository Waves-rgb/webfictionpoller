#if canImport(SwiftUI)
import SwiftUI
import WebFictionCore

struct InboxView: View {
    @Environment(AppState.self) private var app
    @Environment(\.colorScheme) private var scheme

    @State private var items: [InboxItemDto] = []
    @State private var nextCursor: String?
    @State private var hasMore: Bool = false
    @State private var unreadOnly: Bool = true
    @State private var kindFilter: WorkKind? = nil
    @State private var searchText: String = ""
    @State private var loading: Bool = true
    @State private var polling: Bool = false
    @State private var errorMessage: String?
    @State private var path = NavigationPath()

    var body: some View {
        NavigationStack(path: $path) {
            List {
                if !app.isOnline {
                    NoticeBanner(
                        tone: .degraded,
                        message: "Offline — showing cached arrivals. Progress and drops will sync when you reconnect."
                    )
                    .listRowBackground(Color.clear)
                    .listRowSeparator(.hidden)
                }

                if let errorMessage {
                    NoticeBanner(tone: .failure, message: errorMessage, actionTitle: "Retry") {
                        Task { await load(reset: true) }
                    }
                    .listRowBackground(Color.clear)
                    .listRowSeparator(.hidden)
                }

                if filteredItems.isEmpty && !loading {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("Nothing new.")
                            .font(.headline)
                            .foregroundStyle(WeeklyIssuePalette.ink(scheme))
                        Text(unreadOnly ? "Every arrival in your inbox is caught up." : "No recent chapters match these filters.")
                            .font(.subheadline)
                            .foregroundStyle(WeeklyIssuePalette.inkSecondary(scheme))
                    }
                    .padding(.vertical, 24)
                    .listRowBackground(Color.clear)
                } else {
                    ForEach(groupedSections, id: \.0) { bucket, groupItems in
                        Section {
                            ForEach(groupItems) { item in
                                inboxRow(item)
                                    .listRowBackground(WeeklyIssuePalette.ground(scheme))
                                    .swipeActions(edge: .leading, allowsFullSwipe: true) {
                                        Button {
                                            Task { await toggleRead(item) }
                                        } label: {
                                            Label(item.read ? "Unread" : "Read", systemImage: item.read ? "envelope.badge" : "checkmark")
                                        }
                                        .tint(WeeklyIssuePalette.blue)
                                    }
                                    .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                                        Button(role: .destructive) {
                                            Task { await quickDrop(item) }
                                        } label: {
                                            Label("Drop", systemImage: "archivebox")
                                        }
                                        .tint(WeeklyIssuePalette.degraded)
                                    }
                                    .contextMenu {
                                        Button {
                                            Task { await openChapter(item) }
                                        } label: {
                                            Label("Read chapter", systemImage: "book")
                                        }
                                        Button {
                                            path.append(AppRoute.work(item.workID))
                                        } label: {
                                            Label("Open serial", systemImage: "text.book.closed")
                                        }
                                        Button {
                                            Task { await toggleRead(item) }
                                        } label: {
                                            Label(item.read ? "Mark unread" : "Mark read", systemImage: item.read ? "circle" : "checkmark.circle")
                                        }
                                        Divider()
                                        Button(role: .destructive) {
                                            Task { await quickDrop(item) }
                                        } label: {
                                            Label("Drop from my shelves", systemImage: "archivebox")
                                        }
                                    }
                            }
                        } header: {
                            Text(bucket)
                                .font(.caption.weight(.bold))
                                .foregroundStyle(WeeklyIssuePalette.inkSecondary(scheme))
                        }
                    }

                    if hasMore {
                        Button {
                            Task { await load(reset: false) }
                        } label: {
                            HStack {
                                Spacer()
                                Text(loading ? "Loading…" : "Show more")
                                    .font(.subheadline.weight(.semibold))
                                Spacer()
                            }
                        }
                        .listRowBackground(WeeklyIssuePalette.surface(scheme))
                    }
                }
            }
            .listStyle(.plain)
            .scrollContentBackground(.hidden)
            .background(WeeklyIssuePalette.ground(scheme))
            .navigationTitle("Inbox")
            .searchable(text: $searchText, prompt: "Filter inbox")
            .refreshable {
                await load(reset: true)
            }
            .toolbar {
                ToolbarItemGroup(placement: .topBarTrailing) {
                    Menu {
                        Toggle("Unread only", isOn: $unreadOnly)
                        Picker("Kind", selection: $kindFilter) {
                            Text("Prose & comics").tag(WorkKind?.none)
                            Text("Prose").tag(WorkKind?.some(.text))
                            Text("Comics").tag(WorkKind?.some(.comic))
                        }
                    } label: {
                        Image(systemName: unreadOnly ? "line.3.horizontal.decrease.circle.fill" : "line.3.horizontal.decrease.circle")
                    }

                    Button {
                        Task { await checkNow() }
                    } label: {
                        if polling {
                            ProgressView()
                        } else {
                            Image(systemName: "arrow.clockwise")
                        }
                    }
                    .disabled(polling || !app.isOnline)
                }
            }
            .navigationDestination(for: AppRoute.self) { route in
                routeDestination(route)
            }
            .task { await load(reset: true) }
            .onChange(of: unreadOnly) { _, _ in Task { await load(reset: true) } }
            .onChange(of: kindFilter) { _, _ in Task { await load(reset: true) } }
            .onChange(of: app.dataRevision) { _, _ in Task { await load(reset: true) } }
        }
    }

    private var filteredItems: [InboxItemDto] {
        let q = searchText.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return items }
        return items.filter {
            $0.workTitle.lowercased().contains(q)
                || $0.displayTitle.lowercased().contains(q)
                || ProviderInfo.of($0.provider).label.lowercased().contains(q)
        }
    }

    private var groupedSections: [(String, [InboxItemDto])] {
        var order: [String] = []
        var map: [String: [InboxItemDto]] = [:]
        for item in filteredItems {
            let bucket = DateFormatting.dayBucket(item.publishedAt ?? item.firstSeenAt)
            if map[bucket] == nil { order.append(bucket) }
            map[bucket, default: []].append(item)
        }
        return order.map { ($0, map[$0] ?? []) }
    }

    private func inboxRow(_ item: InboxItemDto) -> some View {
        HStack(alignment: .top, spacing: 12) {
            Button {
                Task { await openChapter(item) }
            } label: {
                PartPlate(text: item.partLabel, unread: !item.read)
            }
            .buttonStyle(.plain)

            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 6) {
                    SourceSquare(provider: item.provider)
                    Text(item.workTitle)
                        .font(.body.weight(item.read ? .regular : .semibold))
                        .foregroundStyle(item.read ? WeeklyIssuePalette.inkSecondary(scheme) : WeeklyIssuePalette.ink(scheme))
                        .lineLimit(2)
                }

                Text(item.displayTitle)
                    .font(.subheadline)
                    .foregroundStyle(WeeklyIssuePalette.inkSecondary(scheme))
                    .lineLimit(1)

                HStack(spacing: 6) {
                    Text(ProviderInfo.of(item.provider).label)
                    if let words = item.wordCount, words > 0 {
                        Text("·")
                        Text("\(words.formatted()) words")
                    } else if let pages = item.pageCount, pages > 0 {
                        Text("·")
                        Text("\(pages) pages")
                    }
                    let ago = DateFormatting.relative(item.publishedAt ?? item.firstSeenAt)
                    if !ago.isEmpty {
                        Text("·")
                        Text(ago)
                    }
                }
                .font(.caption)
                .foregroundStyle(WeeklyIssuePalette.inkSecondary(scheme))
            }
            .contentShape(Rectangle())
            .onTapGesture {
                Task { await openChapter(item) }
            }

            Spacer(minLength: 0)

            Button {
                path.append(AppRoute.work(item.workID))
            } label: {
                Image(systemName: "chevron.right")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(WeeklyIssuePalette.inkSecondary(scheme))
                    .padding(6)
            }
            .buttonStyle(.plain)
        }
        .padding(.vertical, 4)
    }

    private func load(reset: Bool) async {
        loading = true
        errorMessage = nil
        defer { loading = false }
        do {
            let page = try await app.client.inbox(
                unreadOnly: unreadOnly,
                kind: kindFilter,
                cursor: reset ? nil : nextCursor
            )
            if reset {
                items = page.items
                await app.cache.saveSnapshot(page.items, name: "inbox")
            } else {
                let seen = Set(items.map(\.id))
                items.append(contentsOf: page.items.filter { !seen.contains($0.id) })
            }
            nextCursor = page.nextCursor
            hasMore = page.hasMore
        } catch let err as APIError where err.isOfflineLike {
            if reset, let cached = await app.cache.loadSnapshot([InboxItemDto].self, name: "inbox") {
                items = cached
            } else {
                errorMessage = err.localizedDescription
            }
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func checkNow() async {
        polling = true
        defer { polling = false }
        do {
            try await app.client.pollAll()
            app.showToast("Checking sources for new chapters")
        } catch {
            app.showToast(error.localizedDescription, isError: true)
        }
    }

    private func toggleRead(_ item: InboxItemDto) async {
        let nextRead = !item.read
        if unreadOnly && nextRead {
            items.removeAll { $0.id == item.id }
        }
        await app.setChapterRead(chapterID: item.chapterID, read: nextRead, title: item.displayTitle)
        if !unreadOnly {
            await load(reset: true)
        }
    }

    private func quickDrop(_ item: InboxItemDto) async {
        items.removeAll { $0.workID == item.workID }
        _ = await app.dropWork(id: item.workID, title: item.workTitle)
    }

    private func openChapter(_ item: InboxItemDto) async {
        // Load work aggregate (or offline snapshot) so Prev/Next navigation works inside the reader.
        let agg: WorkAggregate?
        if let fresh = try? await app.client.workAggregate(id: item.workID) {
            agg = fresh
        } else {
            agg = await app.cache.loadSnapshot(WorkAggregate.self, name: "work_\(item.workID)")
        }
        let chapters = agg?.chapters.items ?? []
        let primaryProvider = agg?.sources.first(where: \.isPrimary)?.provider ?? item.provider
        if item.kind == .comic {
            path.append(AppRoute.comicReader(workID: item.workID, workTitle: item.workTitle, chapterID: item.chapterID, chapters: chapters))
        } else {
            path.append(AppRoute.proseReader(workID: item.workID, workTitle: item.workTitle, chapterID: item.chapterID, chapters: chapters, provider: primaryProvider))
        }
    }

    @ViewBuilder
    private func routeDestination(_ route: AppRoute) -> some View {
        switch route {
        case .work(let id):
            WorkDetailView(workID: id, path: $path)
        case .proseReader(let workID, let workTitle, let chapterID, let chapters, let provider):
            ProseReaderView(workID: workID, workTitle: workTitle, initialChapterID: chapterID, chapters: chapters, provider: provider)
        case .comicReader(let workID, let workTitle, let chapterID, let chapters):
            ComicReaderView(workID: workID, workTitle: workTitle, initialChapterID: chapterID, chapters: chapters)
        }
    }
}
#endif
