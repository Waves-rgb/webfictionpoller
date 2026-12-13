#if canImport(SwiftUI)
import SwiftUI
import WebFictionCore

struct WorkDetailView: View {
    @Environment(AppState.self) private var app
    @Environment(\.colorScheme) private var scheme
    @Environment(\.dismiss) private var dismiss

    let workID: Int
    @Binding var path: NavigationPath

    @State private var aggregate: WorkAggregate?
    @State private var loading: Bool = true
    @State private var errorMessage: String?
    @State private var unreadOnly: Bool = false
    @State private var showNotesEditor: Bool = false
    @State private var notesDraft: String = ""
    @State private var showAddSource: Bool = false
    @State private var newSourceURL: String = ""
    @State private var showDeleteConfirm: Bool = false

    private var primaryProvider: String? {
        aggregate?.sources.first(where: \.isPrimary)?.provider ?? aggregate?.sources.first?.provider
    }

    var body: some View {
        List {
            if let agg = aggregate {
                // Dropped banner
                if agg.library?.isDropped == true {
                    NoticeBanner(
                        tone: .degraded,
                        message: "Dropped — this serial is not checked for updates, and is off your shelves. Your place and downloads are kept.",
                        actionTitle: "Restore to my shelves"
                    ) {
                        Task {
                            if await app.restoreWork(id: agg.work.id, title: agg.work.title) {
                                await load()
                            }
                        }
                    }
                    .listRowBackground(Color.clear)
                    .listRowSeparator(.hidden)
                }

                // Header + Continue reading
                Section {
                    VStack(alignment: .leading, spacing: 8) {
                        Text(agg.work.title)
                            .font(.title2.bold())
                            .foregroundStyle(WeeklyIssuePalette.ink(scheme))
                        HStack(spacing: 6) {
                            if !agg.work.author.isEmpty {
                                Text(agg.work.author)
                                Text("·")
                            }
                            Text(agg.work.kind.label)
                            if !agg.work.publishStatus.isEmpty {
                                Text("·")
                                Text(agg.work.publishStatus)
                            }
                        }
                        .font(.subheadline)
                        .foregroundStyle(WeeklyIssuePalette.inkSecondary(scheme))

                        if let nextID = agg.library?.currentChapterID ?? agg.nextChapterID,
                           let target = agg.chapters.items.first(where: { $0.id == nextID }) {
                            Button {
                                openReader(chapter: target, agg: agg)
                            } label: {
                                HStack {
                                    Image(systemName: agg.work.kind == .comic ? "book.pages" : "book")
                                    Text(agg.library?.currentChapterID != nil
                                        ? "Continue · \(target.displayTitle)"
                                        : "Read · \(target.displayTitle)")
                                        .lineLimit(1)
                                    Spacer()
                                    if let lib = agg.library, lib.currentProgress > 0 && lib.currentProgress < 1 {
                                        Text("\(Int(lib.currentProgress * 100))%")
                                            .font(.caption.monospacedDigit())
                                    }
                                }
                                .font(.subheadline.weight(.semibold))
                                .padding(.horizontal, 14)
                                .padding(.vertical, 11)
                                .background(WeeklyIssuePalette.ink(scheme))
                                .foregroundStyle(WeeklyIssuePalette.ground(scheme))
                                .clipShape(RoundedRectangle(cornerRadius: 2))
                            }
                            .buttonStyle(.plain)
                            .padding(.top, 4)
                        }
                    }
                    .padding(.vertical, 4)
                    .listRowBackground(WeeklyIssuePalette.ground(scheme))
                }

                // Reading controls
                if let lib = agg.library {
                    Section("Your reading") {
                        Picker("Status", selection: Binding(
                            get: { lib.status },
                            set: { newStatus in Task { await updateStatus(newStatus) } }
                        )) {
                            ForEach(LibraryStatus.allCases, id: \.self) { s in
                                Text(s.label).tag(s)
                            }
                        }

                        Picker("Rating", selection: Binding(
                            get: { lib.rating },
                            set: { newRating in Task { await updateRating(newRating) } }
                        )) {
                            Text("Unrated").tag(-1.0)
                            ForEach(Array(stride(from: 1.0, through: 10.0, by: 0.5)), id: \.self) { r in
                                Text(r.rounded() == r ? "\(Int(r))" : String(format: "%.1f", r)).tag(r)
                            }
                        }

                        Toggle("Pinned to top", isOn: Binding(
                            get: { lib.pinned },
                            set: { newPin in Task { await updatePinned(newPin) } }
                        ))

                        Picker("Server offline policy", selection: Binding(
                            get: { lib.archivePolicy },
                            set: { newPolicy in Task { await updatePolicy(newPolicy) } }
                        )) {
                            ForEach(ArchivePolicy.allCases, id: \.self) { p in
                                Text(p.label).tag(p)
                            }
                        }

                        if lib.archivePolicy != .none {
                            Button("Download missing on server") {
                                Task { await archiveNow() }
                            }
                        }

                        // Save to this device (offline cache)
                        if let active = app.downloads.activeTasks[workID] {
                            VStack(alignment: .leading, spacing: 6) {
                                HStack {
                                    Text("Saving to device: \(active.completed)/\(active.total)")
                                        .font(.subheadline.monospacedDigit())
                                    Spacer()
                                    Button("Cancel", role: .destructive) {
                                        app.downloads.cancelDownload(workID: workID)
                                    }
                                    .font(.caption)
                                }
                                ProgressView(value: active.progress)
                            }
                        } else {
                            Menu("Save to this device") {
                                Button("Next 10 unread chapters") {
                                    let unread = agg.chapters.items.filter { !$0.read }
                                    app.downloads.downloadChapters(work: agg.work, chapters: Array(unread.prefix(10)), provider: primaryProvider)
                                }
                                Button("All unread chapters") {
                                    let unread = agg.chapters.items.filter { !$0.read }
                                    app.downloads.downloadChapters(work: agg.work, chapters: unread, provider: primaryProvider)
                                }
                                Button("Every chapter (\(agg.chapters.items.count))") {
                                    app.downloads.downloadChapters(work: agg.work, chapters: agg.chapters.items, provider: primaryProvider)
                                }
                            }
                        }

                        Button {
                            notesDraft = lib.notes
                            showNotesEditor = true
                        } label: {
                            HStack {
                                Text("Notes").foregroundStyle(.primary)
                                Spacer()
                                Text(lib.notes.isEmpty ? "Add note" : lib.notes)
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                            }
                        }
                    }
                }

                // Sources ("Also on")
                Section("Also on") {
                    ForEach(agg.sources) { source in
                        VStack(alignment: .leading, spacing: 4) {
                            HStack(spacing: 6) {
                                SourceSquare(provider: source.provider)
                                Text(ProviderInfo.of(source.provider).label)
                                    .font(.subheadline.weight(.semibold))
                                if source.isPrimary {
                                    Text("Primary")
                                        .font(.caption2.bold())
                                        .padding(.horizontal, 6).padding(.vertical, 2)
                                        .background(WeeklyIssuePalette.blue.opacity(0.18))
                                        .foregroundStyle(WeeklyIssuePalette.blue)
                                }
                                Spacer()
                                Text(source.enabled ? source.health.rawValue : "paused")
                                    .font(.caption2)
                                    .foregroundStyle(source.health == .ok ? WeeklyIssuePalette.okGreen : WeeklyIssuePalette.degraded)
                            }
                            Text(source.url)
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                            if !source.lastError.isEmpty {
                                Text(source.lastError)
                                    .font(.caption2)
                                    .foregroundStyle(WeeklyIssuePalette.vermilion)
                                    .lineLimit(2)
                            }
                        }
                        .contextMenu {
                            if !source.isPrimary {
                                Button("Make primary") { Task { await promoteSource(source.id) } }
                            }
                            Button(source.enabled ? "Pause checking" : "Resume checking") {
                                Task { await toggleSource(source) }
                            }
                            Button("Check now") { Task { await checkSource(source.id) } }
                            if let url = URL(string: source.url) {
                                Link("Open in Safari", destination: url)
                            }
                            if agg.sources.count > 1 {
                                Divider()
                                Button("Remove source", role: .destructive) {
                                    Task { await removeSource(source.id) }
                                }
                            }
                        }
                    }

                    Button {
                        newSourceURL = ""
                        showAddSource = true
                    } label: {
                        Label("Add alternate source", systemImage: "plus")
                    }
                }

                // Chapters
                Section {
                    Toggle("Unread only", isOn: $unreadOnly)
                    let shown = visibleChapters(agg.chapters.items)
                    ForEach(shown) { ch in
                        chapterRow(ch, agg: agg)
                            .swipeActions(edge: .leading, allowsFullSwipe: true) {
                                Button {
                                    Task {
                                        await app.setChapterRead(chapterID: ch.id, read: !ch.read, title: ch.displayTitle)
                                        await load()
                                    }
                                } label: {
                                    Label(ch.read ? "Unread" : "Read", systemImage: ch.read ? "circle" : "checkmark")
                                }
                                .tint(WeeklyIssuePalette.blue)
                            }
                            .contextMenu {
                                Button("Read") { openReader(chapter: ch, agg: agg) }
                                Button(ch.read ? "Mark unread" : "Mark read") {
                                    Task {
                                        await app.setChapterRead(chapterID: ch.id, read: !ch.read, title: ch.displayTitle)
                                        await load()
                                    }
                                }
                                Button("Mark everything up to here read") {
                                    Task { await markReadThrough(ch) }
                                }
                                Button("Save to this device") {
                                    app.downloads.downloadChapters(work: agg.work, chapters: [ch], provider: primaryProvider)
                                }
                            }
                    }
                } header: {
                    let readCount = agg.library?.counters.readCount ?? 0
                    let totalCount = agg.chapters.total
                    Text("Chapters · \(readCount) of \(totalCount) read")
                }

                // About & Drop / Remove
                Section("About this serial") {
                    if !agg.work.description.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                        Text(agg.work.description)
                            .font(.subheadline)
                            .foregroundStyle(WeeklyIssuePalette.ink(scheme))
                    }
                    if agg.library?.isDropped != true {
                        Button {
                            Task {
                                if await app.dropWork(id: agg.work.id, title: agg.work.title) {
                                    await load()
                                }
                            }
                        } label: {
                            Label("Drop from my shelves", systemImage: "archivebox")
                                .foregroundStyle(WeeklyIssuePalette.degraded)
                        }
                    }
                    Button(role: .destructive) {
                        showDeleteConfirm = true
                    } label: {
                        Label("Stop tracking (delete)", systemImage: "trash")
                    }
                }
            } else if loading {
                ProgressView("Loading serial…")
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 40)
            } else if let errorMessage {
                NoticeBanner(tone: .failure, message: errorMessage, actionTitle: "Retry") {
                    Task { await load() }
                }
            }
        }
        .navigationTitle(aggregate?.work.title ?? "Serial")
        .navigationBarTitleDisplayMode(.inline)
        .refreshable { await load() }
        .task { await load() }
        .sheet(isPresented: $showNotesEditor) {
            NavigationStack {
                TextEditor(text: $notesDraft)
                    .padding(12)
                    .navigationTitle("Notes")
                    .navigationBarTitleDisplayMode(.inline)
                    .toolbar {
                        ToolbarItem(placement: .cancellationAction) { Button("Cancel") { showNotesEditor = false } }
                        ToolbarItem(placement: .confirmationAction) {
                            Button("Save") {
                                showNotesEditor = false
                                Task { await saveNotes() }
                            }
                        }
                    }
            }
        }
        .alert("Add alternate source", isPresented: $showAddSource) {
            TextField("https://...", text: $newSourceURL)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
            Button("Add") { Task { await addSource() } }
            Button("Cancel", role: .cancel) {}
        }
        .confirmationDialog(
            "Stop tracking this serial?",
            isPresented: $showDeleteConfirm,
            titleVisibility: .visible
        ) {
            Button("Stop tracking & delete", role: .destructive) {
                Task { await deleteWork() }
            }
            Button("Keep it", role: .cancel) {}
        } message: {
            Text("Chapters, reading progress, and server offline copies will be deleted. Use \"Drop from my shelves\" instead to keep everything.")
        }
    }

    private func visibleChapters(_ all: [ChapterDto]) -> [ChapterDto] {
        unreadOnly ? all.filter { !$0.read } : all
    }

    private func chapterRow(_ ch: ChapterDto, agg: WorkAggregate) -> some View {
        let onDevice = app.downloads.cachedChapterIDs.contains(ch.id)
        return Button {
            openReader(chapter: ch, agg: agg)
        } label: {
            HStack(spacing: 12) {
                PartPlate(text: ch.partLabel, unread: !ch.read)
                VStack(alignment: .leading, spacing: 3) {
                    Text(ch.displayTitle)
                        .font(.subheadline.weight(ch.read ? .regular : .semibold))
                        .foregroundStyle(ch.read ? WeeklyIssuePalette.inkSecondary(scheme) : WeeklyIssuePalette.ink(scheme))
                        .lineLimit(2)
                    HStack(spacing: 6) {
                        if let words = ch.wordCount, words > 0 {
                            Text("\(words.formatted()) words")
                        } else if let pages = ch.pageCount, pages > 0 {
                            Text("\(pages) pages")
                        }
                        if onDevice {
                            Text("· on device")
                                .foregroundStyle(WeeklyIssuePalette.okGreen)
                        } else if ch.hasContent {
                            Text("· archived")
                        }
                    }
                    .font(.caption2)
                    .foregroundStyle(WeeklyIssuePalette.inkSecondary(scheme))
                }
                Spacer(minLength: 0)
            }
            .padding(.vertical, 2)
        }
        .buttonStyle(.plain)
    }

    private func openReader(chapter: ChapterDto, agg: WorkAggregate) {
        if agg.work.kind == .comic {
            path.append(AppRoute.comicReader(workID: agg.work.id, workTitle: agg.work.title, chapterID: chapter.id, chapters: agg.chapters.items))
        } else {
            path.append(AppRoute.proseReader(workID: agg.work.id, workTitle: agg.work.title, chapterID: chapter.id, chapters: agg.chapters.items, provider: primaryProvider))
        }
    }

    private func load() async {
        loading = true
        errorMessage = nil
        defer { loading = false }
        do {
            let agg = try await app.client.workAggregate(id: workID)
            aggregate = agg
            await app.cache.saveSnapshot(agg, name: "work_\(workID)")
        } catch let err as APIError where err.isOfflineLike {
            if let cached = await app.cache.loadSnapshot(WorkAggregate.self, name: "work_\(workID)") {
                aggregate = cached
            } else {
                errorMessage = err.localizedDescription
            }
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func updateStatus(_ s: LibraryStatus) async {
        do { try await app.client.setStatus(workID: workID, status: s); await load() }
        catch { app.showToast(error.localizedDescription, isError: true) }
    }

    private func updateRating(_ r: Double) async {
        do { try await app.client.setRating(workID: workID, rating: r); await load() }
        catch { app.showToast(error.localizedDescription, isError: true) }
    }

    private func updatePinned(_ pinned: Bool) async {
        do { try await app.client.setPinned(workID: workID, pinned: pinned); await load() }
        catch { app.showToast(error.localizedDescription, isError: true) }
    }

    private func updatePolicy(_ policy: ArchivePolicy) async {
        do { try await app.client.setArchivePolicy(workID: workID, policy: policy); await load() }
        catch { app.showToast(error.localizedDescription, isError: true) }
    }

    private func archiveNow() async {
        do { try await app.client.archiveNow(workID: workID); app.showToast("Fetching missing chapters on server") }
        catch { app.showToast(error.localizedDescription, isError: true) }
    }

    private func saveNotes() async {
        do { try await app.client.setNotes(workID: workID, notes: notesDraft); app.showToast("Notes saved"); await load() }
        catch { app.showToast(error.localizedDescription, isError: true) }
    }

    private func addSource() async {
        let u = newSourceURL.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !u.isEmpty else { return }
        do { try await app.client.addSource(workID: workID, url: u); app.showToast("Source added"); await load() }
        catch { app.showToast(error.localizedDescription, isError: true) }
    }

    private func promoteSource(_ id: Int) async {
        do { try await app.client.promoteSource(id: id); app.showToast("Primary source updated"); await load() }
        catch { app.showToast(error.localizedDescription, isError: true) }
    }

    private func toggleSource(_ source: SourceDto) async {
        do {
            if source.enabled { try await app.client.disableSource(id: source.id) }
            else { try await app.client.enableSource(id: source.id) }
            await load()
        } catch { app.showToast(error.localizedDescription, isError: true) }
    }

    private func checkSource(_ id: Int) async {
        do { try await app.client.checkSourceNow(id: id); app.showToast("Checking source now") }
        catch { app.showToast(error.localizedDescription, isError: true) }
    }

    private func removeSource(_ id: Int) async {
        do { try await app.client.removeSource(id: id); app.showToast("Source removed"); await load() }
        catch { app.showToast(error.localizedDescription, isError: true) }
    }

    private func markReadThrough(_ ch: ChapterDto) async {
        do {
            try await app.client.readThrough(workID: workID, chapterID: ch.id)
            app.showToast("Marked chapters read through \(ch.displayTitle)")
            await app.refreshTotals()
            await load()
        } catch { app.showToast(error.localizedDescription, isError: true) }
    }

    private func deleteWork() async {
        do {
            try await app.client.deleteWork(id: workID)
            app.dataRevision += 1
            await app.refreshTotals()
            app.showToast("Removed from library")
            dismiss()
        } catch { app.showToast(error.localizedDescription, isError: true) }
    }
}
#endif
