#if canImport(SwiftUI)
import SwiftUI
import WebFictionCore

enum ShelfFilterOption: Hashable {
    case all
    case status(LibraryStatus)
    case droppedView

    var label: String {
        switch self {
        case .all: "All shelves"
        case .status(let s): s.label
        case .droppedView: "Dropped"
        }
    }
}

struct LibraryView: View {
    @Environment(AppState.self) private var app
    @Environment(\.colorScheme) private var scheme

    @State private var items: [LibraryItemDto] = []
    @State private var totals: TotalsResponse?
    @State private var nextCursor: String?
    @State private var hasMore: Bool = false
    @State private var searchText: String = ""
    @State private var shelfFilter: ShelfFilterOption = .all
    @State private var kindFilter: WorkKind? = nil
    @State private var pinnedOnly: Bool = false
    @State private var sort: LibrarySort = .recentlyUpdated
    @State private var loading: Bool = true
    @State private var errorMessage: String?
    @State private var showAddSheet: Bool = false
    @State private var path = NavigationPath()

    private var isDroppedView: Bool {
        shelfFilter == .droppedView
    }

    var body: some View {
        NavigationStack(path: $path) {
            List {
                if let totals, !isDroppedView {
                    HStack(spacing: 8) {
                        Text("\(totals.totals.works.formatted()) stories")
                        Text("·")
                        Text("\(totals.totals.unread.formatted()) unread")
                        Text("·")
                        Text("\(totals.totals.read.formatted()) read")
                    }
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(WeeklyIssuePalette.inkSecondary(scheme))
                    .listRowBackground(WeeklyIssuePalette.ground(scheme))
                }

                if isDroppedView {
                    NoticeBanner(
                        tone: .degraded,
                        message: "Dropped: no longer checked for updates, and off your shelves. Reading progress and downloads are kept — restore one and it is back as it was."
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

                if items.isEmpty && !loading {
                    VStack(alignment: .leading, spacing: 8) {
                        Text(isDroppedView ? "Nothing is dropped." : "No stories match.")
                            .font(.headline)
                            .foregroundStyle(WeeklyIssuePalette.ink(scheme))
                        Text(
                            isDroppedView
                                ? "Swipe left on any story on your shelf or inbox to quick-drop it while keeping its reading state and downloads."
                                : "Try clearing your filters or paste a story URL with +."
                        )
                        .font(.subheadline)
                        .foregroundStyle(WeeklyIssuePalette.inkSecondary(scheme))
                    }
                    .padding(.vertical, 24)
                    .listRowBackground(Color.clear)
                } else {
                    ForEach(items) { item in
                        shelfRow(item)
                            .listRowBackground(WeeklyIssuePalette.ground(scheme))
                            .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                                if isDroppedView {
                                    Button {
                                        Task { await restoreItem(item) }
                                    } label: {
                                        Label("Restore", systemImage: "arrow.uturn.backward")
                                    }
                                    .tint(WeeklyIssuePalette.okGreen)
                                } else {
                                    Button(role: .destructive) {
                                        Task { await dropItem(item) }
                                    } label: {
                                        Label("Drop", systemImage: "archivebox")
                                    }
                                    .tint(WeeklyIssuePalette.degraded)
                                }
                            }
                            .contextMenu {
                                Button {
                                    path.append(AppRoute.work(item.work.id))
                                } label: {
                                    Label("Open serial", systemImage: "book.closed")
                                }
                                if isDroppedView {
                                    Button {
                                        Task { await restoreItem(item) }
                                    } label: {
                                        Label("Restore to my shelves", systemImage: "arrow.uturn.backward")
                                    }
                                } else {
                                    Button(role: .destructive) {
                                        Task { await dropItem(item) }
                                    } label: {
                                        Label("Drop from my shelves", systemImage: "archivebox")
                                    }
                                }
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
            .navigationTitle(isDroppedView ? "Dropped" : "Library")
            .searchable(text: $searchText, prompt: "Search titles and authors")
            .refreshable {
                await load(reset: true)
            }
            .toolbar {
                ToolbarItemGroup(placement: .topBarTrailing) {
                    Menu {
                        Section("View") {
                            filterButton("All shelves", option: .all)
                            filterButton("Reading", option: .status(.reading))
                            filterButton("Caught up", option: .status(.caughtUp))
                            filterButton("Plan to read", option: .status(.planToRead))
                            filterButton("On hold", option: .status(.onHold))
                            filterButton("Finished", option: .status(.completed))
                            Divider()
                            let dropLabel = app.droppedWorksCount > 0 ? "Dropped — \(app.droppedWorksCount)" : "Dropped"
                            filterButton(dropLabel, option: .droppedView)
                        }
                        Section("Kind") {
                            Picker("Kind", selection: $kindFilter) {
                                Text("Prose & comics").tag(WorkKind?.none)
                                Text("Prose").tag(WorkKind?.some(.text))
                                Text("Comics").tag(WorkKind?.some(.comic))
                            }
                            Toggle("Pinned only", isOn: $pinnedOnly)
                        }
                        Section("Sort") {
                            Picker("Sort", selection: $sort) {
                                ForEach(LibrarySort.allCases, id: \.self) { s in
                                    Text(s.label).tag(s)
                                }
                            }
                        }
                    } label: {
                        Image(systemName: shelfFilter == .all && kindFilter == nil && !pinnedOnly
                            ? "line.3.horizontal.decrease.circle"
                            : "line.3.horizontal.decrease.circle.fill")
                    }

                    Button {
                        showAddSheet = true
                    } label: {
                        Image(systemName: "plus")
                    }
                }
            }
            .sheet(isPresented: $showAddSheet) {
                AddWorkSheet { addedWorkID in
                    Task {
                        await load(reset: true)
                        if let addedWorkID {
                            path.append(AppRoute.work(addedWorkID))
                        }
                    }
                }
            }
            .navigationDestination(for: AppRoute.self) { route in
                switch route {
                case .work(let id):
                    WorkDetailView(workID: id, path: $path)
                case .proseReader(let workID, let workTitle, let chapterID, let chapters, let provider):
                    ProseReaderView(workID: workID, workTitle: workTitle, initialChapterID: chapterID, chapters: chapters, provider: provider)
                case .comicReader(let workID, let workTitle, let chapterID, let chapters):
                    ComicReaderView(workID: workID, workTitle: workTitle, initialChapterID: chapterID, chapters: chapters)
                }
            }
            .task { await load(reset: true) }
            .onChange(of: shelfFilter) { _, _ in Task { await load(reset: true) } }
            .onChange(of: kindFilter) { _, _ in Task { await load(reset: true) } }
            .onChange(of: pinnedOnly) { _, _ in Task { await load(reset: true) } }
            .onChange(of: sort) { _, _ in Task { await load(reset: true) } }
            .onChange(of: searchText) { _, _ in Task { await load(reset: true) } }
            .onChange(of: app.dataRevision) { _, _ in Task { await load(reset: true) } }
        }
    }

    private func filterButton(_ title: String, option: ShelfFilterOption) -> some View {
        Button {
            shelfFilter = option
        } label: {
            if shelfFilter == option {
                Label(title, systemImage: "checkmark")
            } else {
                Text(title)
            }
        }
    }

    private func shelfRow(_ item: LibraryItemDto) -> some View {
        let unread = item.library.counters.unreadCount
        let total = item.library.counters.chapterCount
        let plateText = unread > 0 ? String(unread) : (total > 0 ? String(total) : "—")
        let provider = item.source?.provider ?? ""

        return Button {
            path.append(AppRoute.work(item.work.id))
        } label: {
            HStack(alignment: .top, spacing: 12) {
                PartPlate(text: plateText, unread: unread > 0)

                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 6) {
                        SourceSquare(provider: provider)
                        Text(item.work.title)
                            .font(.body.weight(unread > 0 ? .semibold : .regular))
                            .foregroundStyle(WeeklyIssuePalette.ink(scheme))
                            .lineLimit(2)
                        if item.library.pinned {
                            Image(systemName: "pin.fill")
                                .font(.caption2)
                                .foregroundStyle(WeeklyIssuePalette.degraded)
                        }
                    }

                    HStack(spacing: 6) {
                        if !item.work.author.isEmpty {
                            Text(item.work.author)
                            Text("·")
                        }
                        Text(ProviderInfo.of(provider).label)
                        Text("·")
                        Text(item.library.status.label)
                    }
                    .font(.caption)
                    .foregroundStyle(WeeklyIssuePalette.inkSecondary(scheme))
                    .lineLimit(1)

                    HStack(spacing: 6) {
                        if total > 0 {
                            Text("\(item.library.counters.readCount) of \(total) read")
                        }
                        if item.library.rating >= 0 {
                            Text("·")
                            Text(String(format: "%.1f", item.library.rating))
                        }
                        let ago = DateFormatting.relative(item.library.lastUpdateAt ?? item.library.updatedAt)
                        if !ago.isEmpty {
                            Text("·")
                            Text(ago)
                        }
                    }
                    .font(.caption2)
                    .foregroundStyle(WeeklyIssuePalette.inkSecondary(scheme))
                }
                Spacer(minLength: 0)
            }
            .padding(.vertical, 4)
        }
        .buttonStyle(.plain)
    }

    private func load(reset: Bool) async {
        loading = true
        errorMessage = nil
        defer { loading = false }

        let statusArg: LibraryStatus?
        switch shelfFilter {
        case .status(let s): statusArg = s
        default: statusArg = nil
        }

        do {
            async let totalsFetch = app.client.libraryTotals()
            let page = try await app.client.library(
                search: searchText.isEmpty ? nil : searchText,
                status: statusArg,
                kind: kindFilter,
                pinnedOnly: pinnedOnly,
                droppedOnly: isDroppedView,
                sort: sort,
                cursor: reset ? nil : nextCursor
            )
            if let t = try? await totalsFetch {
                totals = t
                app.unreadInboxCount = t.totals.newUnread
                app.droppedWorksCount = t.dropped
            }
            if reset {
                items = page.items
                if !isDroppedView && searchText.isEmpty && statusArg == nil && kindFilter == nil && !pinnedOnly {
                    await app.cache.saveSnapshot(page.items, name: "library")
                }
            } else {
                let seen = Set(items.map(\.id))
                items.append(contentsOf: page.items.filter { !seen.contains($0.id) })
            }
            nextCursor = page.nextCursor
            hasMore = page.hasMore
        } catch let err as APIError where err.isOfflineLike {
            if reset && !isDroppedView,
               let cached = await app.cache.loadSnapshot([LibraryItemDto].self, name: "library") {
                items = cached
            } else {
                errorMessage = err.localizedDescription
            }
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func dropItem(_ item: LibraryItemDto) async {
        items.removeAll { $0.id == item.id }
        _ = await app.dropWork(id: item.work.id, title: item.work.title)
    }

    private func restoreItem(_ item: LibraryItemDto) async {
        items.removeAll { $0.id == item.id }
        _ = await app.restoreWork(id: item.work.id, title: item.work.title)
    }
}

/// Paste-a-URL sheet with live job stage polling & instant restore of dropped works.
struct AddWorkSheet: View {
    @Environment(AppState.self) private var app
    @Environment(\.dismiss) private var dismiss
    let onFinished: (Int?) -> Void

    @State private var urlText: String = ""
    @State private var statusText: String = ""
    @State private var busy: Bool = false
    @State private var errorMessage: String?

    var body: some View {
        NavigationStack {
            Form {
                Section("Story or manga URL") {
                    TextField("https://www.royalroad.com/fiction/...", text: $urlText)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .keyboardType(.URL)
                }

                if !statusText.isEmpty {
                    Section {
                        HStack(spacing: 10) {
                            if busy { ProgressView() }
                            Text(statusText).font(.subheadline)
                        }
                    }
                }

                if let errorMessage {
                    Section {
                        Text(errorMessage)
                            .font(.subheadline)
                            .foregroundStyle(WeeklyIssuePalette.vermilion)
                    }
                }
            }
            .navigationTitle("Track a story")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(busy ? "Adding…" : "Add") {
                        Task { await add() }
                    }
                    .disabled(busy || urlText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
        }
    }

    private func add() async {
        let trimmed = urlText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        busy = true
        errorMessage = nil
        statusText = "Resolving location…"
        defer { busy = false }

        do {
            let res = try await app.client.trackWork(url: trimmed)
            if res.restored == true, let workID = res.workID {
                statusText = "Restored to your shelves — checking for updates."
                app.showToast("Restored to your shelves")
                onFinished(workID)
                dismiss()
                return
            }
            if let jobID = res.jobID {
                statusText = "Fetching chapters…"
                for _ in 0..<60 {
                    try? await Task.sleep(nanoseconds: 1_000_000_000)
                    if let status = try? await app.client.jobStatus(id: jobID) {
                        if status.job.state == "dead" {
                            errorMessage = status.job.lastError ?? "The source did not answer."
                            statusText = ""
                            return
                        }
                        if status.finished {
                            app.showToast("Added to your library")
                            onFinished(nil)
                            dismiss()
                            return
                        }
                    }
                }
                app.showToast("Tracking queued — chapters will appear shortly")
                onFinished(nil)
                dismiss()
            }
        } catch {
            errorMessage = error.localizedDescription
            statusText = ""
        }
    }
}
#endif
