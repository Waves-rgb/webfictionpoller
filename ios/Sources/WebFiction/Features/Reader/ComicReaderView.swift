#if canImport(SwiftUI) && canImport(UIKit)
import SwiftUI
import UIKit
import WebFictionCore

/// Native SwiftUI comic & manga reader supporting vertical webtoon strip,
/// paged LTR, and paged RTL (manga), pinch-to-zoom, offline caching, and
/// synced page progress via `/api/v2/chapters/{id}/progress`.
struct ComicReaderView: View {
    @Environment(AppState.self) private var app

    let workID: Int
    let workTitle: String
    let chapters: [ChapterDto]

    @State private var currentChapterID: Int
    @State private var pages: [PageDto] = []
    @State private var pageImages: [Int: UIImage] = [:]
    @State private var currentPage: Int = 0
    @State private var loading: Bool = true
    @State private var statusMessage: String = "Loading pages…"
    @State private var errorMessage: String?
    @State private var barsHidden: Bool = false
    @State private var isRead: Bool = false
    @State private var zoomScale: CGFloat = 1.0

    init(workID: Int, workTitle: String, initialChapterID: Int, chapters: [ChapterDto]) {
        self.workID = workID
        self.workTitle = workTitle
        self.chapters = chapters
        _currentChapterID = State(initialValue: initialChapterID)
    }

    private var currentIndex: Int { chapters.firstIndex { $0.id == currentChapterID } ?? 0 }
    private var currentChapter: ChapterDto? { chapters.first { $0.id == currentChapterID } }
    private var prevChapter: ChapterDto? { currentIndex > 0 ? chapters[currentIndex - 1] : nil }
    private var nextChapter: ChapterDto? { currentIndex + 1 < chapters.count ? chapters[currentIndex + 1] : nil }
    private var mode: ComicReadingMode { app.readerSettings.comicMode }

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()

            if loading && pages.isEmpty {
                VStack(spacing: 12) {
                    ProgressView().tint(.white)
                    Text(statusMessage)
                        .font(.caption)
                        .foregroundStyle(.white.opacity(0.75))
                }
            } else if let errorMessage, pages.isEmpty {
                VStack(spacing: 12) {
                    Text(errorMessage).foregroundStyle(.white).multilineTextAlignment(.center)
                    Button("Retry") { Task { await loadChapter() } }
                        .buttonStyle(.borderedProminent)
                }
                .padding()
            } else if mode == .vertical {
                verticalReader
            } else {
                pagedReader
            }

            if !barsHidden {
                VStack {
                    Spacer()
                    bottomBar
                }
            }
        }
        .navigationTitle(barsHidden ? "" : (currentChapter?.displayTitle ?? workTitle))
        .navigationBarTitleDisplayMode(.inline)
        .toolbar(barsHidden ? .hidden : .visible, for: .navigationBar)
        .toolbar(.hidden, for: .tabBar)
        .toolbarBackground(Color.black.opacity(0.9), for: .navigationBar)
        .toolbarColorScheme(.dark, for: .navigationBar)
        .toolbar {
            ToolbarItemGroup(placement: .topBarTrailing) {
                Menu {
                    Picker("Mode", selection: Binding(
                        get: { app.readerSettings.comicMode },
                        set: { app.readerSettings.comicMode = $0 }
                    )) {
                        ForEach(ComicReadingMode.allCases, id: \.self) { m in
                            Text(m.label).tag(m)
                        }
                    }
                } label: {
                    Image(systemName: "rectangle.grid.1x2")
                }

                Button { Task { await toggleRead() } } label: {
                    Image(systemName: isRead ? "checkmark.circle.fill" : "checkmark.circle")
                        .foregroundStyle(isRead ? WeeklyIssuePalette.okGreen : .white)
                }
            }
        }
        .task(id: currentChapterID) {
            await loadChapter()
        }
        .onChange(of: currentPage) { _, newPage in
            let frac = Double(newPage + 1) / Double(max(1, pages.count))
            let chID = currentChapterID
            Task { await app.saveProgress(chapterID: chID, progress: min(frac, 0.99), anchor: nil) }
        }
    }

    private var verticalReader: some View {
        ScrollView {
            LazyVStack(spacing: 2) {
                ForEach(pages) { page in
                    pageView(page)
                        .onAppear {
                            currentPage = page.pageIndex
                            Task { await ensureImage(page) }
                        }
                }
            }
            .padding(.bottom, 80)
        }
        .onTapGesture {
            withAnimation(.easeInOut(duration: 0.2)) { barsHidden.toggle() }
        }
    }

    private var pagedReader: some View {
        let ordered = mode == .pagedRTL ? Array(pages.reversed()) : pages
        return TabView(selection: Binding(
            get: { currentPage },
            set: { idx in
                currentPage = idx
                if let p = pages.first(where: { $0.pageIndex == idx }) {
                    Task { await ensureImage(p) }
                }
            }
        )) {
            ForEach(ordered) { page in
                ScrollView([.horizontal, .vertical]) {
                    pageView(page)
                        .scaleEffect(zoomScale)
                        .gesture(
                            MagnifyGesture()
                                .onChanged { value in
                                    zoomScale = min(max(value.magnification, 1.0), 3.5)
                                }
                        )
                        .onTapGesture(count: 2) {
                            withAnimation { zoomScale = zoomScale > 1.1 ? 1.0 : 2.0 }
                        }
                        .onTapGesture {
                            withAnimation(.easeInOut(duration: 0.2)) { barsHidden.toggle() }
                        }
                }
                .tag(page.pageIndex)
                .onAppear {
                    Task { await ensureImage(page) }
                }
            }
        }
        .tabViewStyle(.page(indexDisplayMode: .never))
    }

    @ViewBuilder
    private func pageView(_ page: PageDto) -> some View {
        if let img = pageImages[page.pageIndex] {
            Image(uiImage: img)
                .resizable()
                .scaledToFit()
                .frame(maxWidth: .infinity)
        } else {
            let ratio: CGFloat = {
                if let w = page.width, let h = page.height, w > 0, h > 0 {
                    return CGFloat(w) / CGFloat(h)
                }
                return 0.7
            }()
            ZStack {
                Color(hex: 0x1A1815)
                VStack(spacing: 8) {
                    ProgressView().tint(.white)
                    Text("Page \(page.pageIndex + 1)")
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(.white.opacity(0.65))
                }
            }
            .aspectRatio(ratio, contentMode: .fit)
            .frame(maxWidth: .infinity)
        }
    }

    private var bottomBar: some View {
        HStack(spacing: 14) {
            Button {
                if let prev = prevChapter { switchChapter(prev.id) }
            } label: {
                Label("Prev", systemImage: "chevron.left").font(.caption.weight(.semibold))
            }
            .disabled(prevChapter == nil)

            Spacer()

            Text("\(currentPage + 1) / \(max(1, pages.count))")
                .font(.caption.monospacedDigit())
                .foregroundStyle(.white.opacity(0.85))

            Button {
                Task { await toggleRead() }
            } label: {
                Text(isRead ? "Read" : "Mark read")
                    .font(.caption.weight(.semibold))
                    .padding(.horizontal, 10)
                    .padding(.vertical, 5)
                    .background(isRead ? Color.clear : Color.white)
                    .foregroundStyle(isRead ? Color.white.opacity(0.7) : Color.black)
                    .overlay(RoundedRectangle(cornerRadius: 2).stroke(Color.white.opacity(0.4), lineWidth: 1))
            }

            Spacer()

            Button {
                if let next = nextChapter { switchChapter(next.id) }
            } label: {
                Label("Next", systemImage: "chevron.right").font(.caption.weight(.semibold))
            }
            .disabled(nextChapter == nil)
        }
        .foregroundStyle(.white)
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
        .background(Color.black.opacity(0.88))
    }

    private func switchChapter(_ id: Int) {
        pages = []
        pageImages = [:]
        currentPage = 0
        zoomScale = 1.0
        currentChapterID = id
    }

    private func loadChapter() async {
        loading = true
        errorMessage = nil
        statusMessage = "Loading pages…"
        isRead = currentChapter?.read ?? false

        // Check local cache first so offline reading opens immediately.
        if let cached = await app.cache.pageManifest(currentChapterID), !cached.isEmpty {
            pages = cached
            await restorePageIndex()
            loading = false
            for p in cached.prefix(3) { await ensureImage(p) }
            return
        }

        do {
            statusMessage = "Fetching comic pages…"
            let fetched = try await app.downloads.fetchComicChapter(chapterID: currentChapterID)
            pages = fetched
            await restorePageIndex()
            loading = false
            for p in fetched.prefix(3) { await ensureImage(p) }
        } catch {
            errorMessage = error.localizedDescription
            loading = false
        }
    }

    private func restorePageIndex() async {
        let local = await app.outbox.loadPlace(chapterID: currentChapterID)
        let frac = local?.fraction ?? currentChapter?.progress ?? 0
        if frac > 0, !pages.isEmpty {
            let idx = min(max(Int(round(frac * Double(pages.count))) - 1, 0), pages.count - 1)
            currentPage = idx
        }
    }

    private func ensureImage(_ page: PageDto) async {
        if pageImages[page.pageIndex] != nil { return }
        if let key = page.blobKey {
            if let data = await app.cache.blob(key), let img = UIImage(data: data) {
                pageImages[page.pageIndex] = img
                return
            }
            if let data = try? await app.client.fetchBlob(key: key), let img = UIImage(data: data) {
                await app.cache.saveBlob(key, data: data)
                pageImages[page.pageIndex] = img
                return
            }
        }
        if let data = try? await app.client.fetchPageImage(chapterID: page.chapterID, index: page.pageIndex),
           let img = UIImage(data: data) {
            if let key = page.blobKey { await app.cache.saveBlob(key, data: data) }
            pageImages[page.pageIndex] = img
        }
    }

    private func toggleRead() async {
        let next = !isRead
        isRead = next
        await app.setChapterRead(chapterID: currentChapterID, read: next, title: currentChapter?.displayTitle)
    }
}
#endif
