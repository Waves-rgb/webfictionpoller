#if canImport(SwiftUI)
import SwiftUI
import WebFictionCore

struct DiscoverView: View {
    @Environment(AppState.self) private var app
    @Environment(\.colorScheme) private var scheme

    @State private var query: String = ""
    @State private var includeAO3: Bool = false
    @State private var searching: Bool = false
    @State private var libraryHits: [LibraryItemDto] = []
    @State private var engineStatuses: [String: String] = [:]
    @State private var cards: [SearchCard] = []
    @State private var errorMessage: String?
    @State private var trackingURLs: Set<String> = []
    @State private var trackedCardIDs: [String: Int] = [:]
    @State private var searchTask: Task<Void, Never>?
    @State private var path = NavigationPath()

    var body: some View {
        NavigationStack(path: $path) {
            List {
                Section {
                    HStack(spacing: 8) {
                        TextField("Search all sites or paste a URL", text: $query)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .submitLabel(.search)
                            .onSubmit { runSearch() }

                        Button(searching ? "Stop" : "Search") {
                            if searching {
                                searchTask?.cancel()
                                searching = false
                            } else {
                                runSearch()
                            }
                        }
                        .font(.subheadline.weight(.semibold))
                        .disabled(query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && !searching)
                    }

                    Toggle("Include Archive of Our Own (slower)", isOn: $includeAO3)
                        .font(.subheadline)
                }

                // Direct URL detection
                if isLikelyURL(query) {
                    Section("Direct address") {
                        Button {
                            Task { await trackDirectURL(query) }
                        } label: {
                            Label("Track this URL", systemImage: "plus.circle.fill")
                                .font(.subheadline.weight(.semibold))
                        }
                    }
                }

                if let errorMessage {
                    NoticeBanner(tone: .failure, message: errorMessage)
                        .listRowBackground(Color.clear)
                        .listRowSeparator(.hidden)
                }

                // Engine progress chips
                if !engineStatuses.isEmpty {
                    Section("Engines") {
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: 8) {
                                ForEach(engineStatuses.keys.sorted(), id: \.self) { prov in
                                    HStack(spacing: 5) {
                                        SourceSquare(provider: prov)
                                        Text("\(ProviderInfo.of(prov).label): \(engineStatuses[prov] ?? "")")
                                            .font(.caption2)
                                    }
                                    .padding(.horizontal, 8)
                                    .padding(.vertical, 5)
                                    .background(WeeklyIssuePalette.surface(scheme))
                                    .overlay(RoundedRectangle(cornerRadius: 2).stroke(WeeklyIssuePalette.rule(scheme), lineWidth: 1))
                                }
                            }
                        }
                    }
                }

                // Local library matches
                if !libraryHits.isEmpty {
                    Section("In your library") {
                        ForEach(libraryHits) { item in
                            Button {
                                path.append(AppRoute.work(item.work.id))
                            } label: {
                                HStack(spacing: 10) {
                                    SourceSquare(provider: item.source?.provider ?? "")
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(item.work.title)
                                            .font(.subheadline.weight(.semibold))
                                            .foregroundStyle(WeeklyIssuePalette.ink(scheme))
                                        Text("\(item.work.author) · \(item.work.kind.label)")
                                            .font(.caption)
                                            .foregroundStyle(WeeklyIssuePalette.inkSecondary(scheme))
                                    }
                                    Spacer()
                                    Image(systemName: "chevron.right")
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }

                // Merged cross-site cards
                if !cards.isEmpty {
                    Section("Across sites (\(cards.count))") {
                        ForEach(cards) { card in
                            cardRow(card)
                        }
                    }
                } else if searching {
                    HStack(spacing: 10) {
                        ProgressView()
                        Text("Searching engines…").font(.subheadline).foregroundStyle(.secondary)
                    }
                    .padding(.vertical, 12)
                }
            }
            .navigationTitle("Discover")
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
        }
    }

    private func cardRow(_ card: SearchCard) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .top) {
                VStack(alignment: .leading, spacing: 3) {
                    Text(card.title)
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(WeeklyIssuePalette.ink(scheme))
                    HStack(spacing: 6) {
                        if !card.author.isEmpty {
                            Text(card.author)
                            Text("·")
                        }
                        Text(card.kind == "comic" ? "Comic" : "Prose")
                        if let ch = card.chapterCount, ch > 0 {
                            Text("·")
                            Text("\(ch) ch")
                        }
                    }
                    .font(.caption)
                    .foregroundStyle(WeeklyIssuePalette.inkSecondary(scheme))
                }
                Spacer(minLength: 8)
                if let workID = card.tracked?.workID ?? trackedCardIDs[card.id] {
                    Button("Open") {
                        path.append(AppRoute.work(workID))
                    }
                    .buttonStyle(.bordered)
                    .font(.caption.weight(.semibold))
                } else if let primary = card.sources.first {
                    Button(trackingURLs.contains(primary.url) ? "Adding…" : "Track") {
                        Task { await trackCard(card, source: primary) }
                    }
                    .buttonStyle(.borderedProminent)
                    .font(.caption.weight(.semibold))
                    .disabled(trackingURLs.contains(primary.url))
                }
            }

            // Source badges
            HStack(spacing: 8) {
                ForEach(card.sources) { src in
                    HStack(spacing: 4) {
                        SourceSquare(provider: src.provider)
                        Text(ProviderInfo.of(src.provider).label)
                            .font(.caption2)
                            .foregroundStyle(WeeklyIssuePalette.inkSecondary(scheme))
                    }
                }
            }

            if let summary = card.summary, !summary.isEmpty {
                Text(summary)
                    .font(.caption)
                    .foregroundStyle(WeeklyIssuePalette.inkSecondary(scheme))
                    .lineLimit(3)
            }
        }
        .padding(.vertical, 4)
    }

    private func isLikelyURL(_ s: String) -> Bool {
        let t = s.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return t.hasPrefix("http://") || t.hasPrefix("https://")
    }

    private func runSearch() {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !q.isEmpty else { return }
        if isLikelyURL(q) {
            Task { await trackDirectURL(q) }
            return
        }
        searchTask?.cancel()
        searching = true
        errorMessage = nil
        cards = []
        libraryHits = []
        engineStatuses = [:]

        searchTask = Task {
            // 1. Local shelf search first.
            if let page = try? await app.client.library(search: q, sort: .title, limit: 20) {
                libraryHits = page.items
            }

            // 2. Streaming SSE metasearch across sites.
            var items = [URLQueryItem(name: "q", value: q)]
            if includeAO3 { items.append(URLQueryItem(name: "ao3", value: "true")) }

            do {
                let stream = app.client.streamSSE(path: "/api/v2/search", queryItems: items)
                for try await frame in stream {
                    if Task.isCancelled { break }
                    let data = Data(frame.data.utf8)
                    switch frame.event {
                    case "hits":
                        if let ev = try? JSONDecoder().decode(SearchHitsEvent.self, from: data) {
                            if let err = ev.error, !err.isEmpty {
                                engineStatuses[ev.provider] = "failed"
                            } else {
                                engineStatuses[ev.provider] = "\(ev.hits.count)"
                            }
                        }
                    case "cards":
                        if let ev = try? JSONDecoder().decode(SearchCardsEvent.self, from: data) {
                            cards = ev.cards
                        }
                    case "error":
                        errorMessage = frame.data
                    case "done":
                        break
                    default:
                        break
                    }
                }
            } catch {
                if !Task.isCancelled {
                    errorMessage = error.localizedDescription
                }
            }
            searching = false
        }
    }

    private func trackCard(_ card: SearchCard, source: CardSource) async {
        trackingURLs.insert(source.url)
        defer { trackingURLs.remove(source.url) }
        do {
            let res = try await app.client.trackWork(
                url: source.url,
                provider: source.provider,
                extID: source.extID,
                title: card.title
            )
            if res.restored == true, let wid = res.workID {
                trackedCardIDs[card.id] = wid
                app.showToast("Restored — \(card.title)")
            } else {
                app.showToast("Tracking — \(card.title)")
            }
            app.dataRevision += 1
        } catch {
            app.showToast(error.localizedDescription, isError: true)
        }
    }

    private func trackDirectURL(_ raw: String) async {
        let u = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        do {
            let res = try await app.client.trackWork(url: u)
            if res.restored == true, let wid = res.workID {
                app.showToast("Restored to your shelves")
                path.append(AppRoute.work(wid))
            } else {
                app.showToast("Tracking started")
            }
            app.dataRevision += 1
        } catch {
            app.showToast(error.localizedDescription, isError: true)
        }
    }
}
#endif
