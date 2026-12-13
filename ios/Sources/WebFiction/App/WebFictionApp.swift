#if canImport(SwiftUI)
import SwiftUI
import WebFictionCore

@main
struct WebFictionApp: App {
    @State private var app = AppState()
    @Environment(\.scenePhase) private var scenePhase

    var body: some Scene {
        WindowGroup {
            RootView()
                .environment(app)
                .preferredColorScheme(app.colorSchemePref.colorScheme)
                .onChange(of: scenePhase) { _, phase in
                    if phase == .active {
                        Task { await app.onAppLaunchOrForeground() }
                    }
                }
        }
    }
}

/// Typed navigation destinations shared across tabs.
enum AppRoute: Hashable {
    case work(Int)
    case proseReader(workID: Int, workTitle: String, chapterID: Int, chapters: [ChapterDto], provider: String?)
    case comicReader(workID: Int, workTitle: String, chapterID: Int, chapters: [ChapterDto])
}

struct RootView: View {
    @Environment(AppState.self) private var app
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        ZStack(alignment: .bottom) {
            if app.isLoggedIn {
                MainTabView()
            } else {
                LoginView()
            }

            if let toast = app.activeToast {
                toastOverlay(toast)
                    .transition(.move(edge: .bottom).combined(with: .opacity))
                    .padding(.horizontal, 14)
                    .padding(.bottom, app.isLoggedIn ? 62 : 20)
            }
        }
        .animation(.easeOut(duration: 0.2), value: app.activeToast?.id)
        .task {
            await app.onAppLaunchOrForeground()
        }
    }

    private func toastOverlay(_ toast: AppToast) -> some View {
        HStack(spacing: 10) {
            Rectangle()
                .fill(toast.isError ? WeeklyIssuePalette.vermilion : WeeklyIssuePalette.blue)
                .frame(width: 8, height: 8)
            Text(toast.message)
                .font(.subheadline.weight(.medium))
                .foregroundStyle(WeeklyIssuePalette.ink(scheme))
                .lineLimit(2)
            Spacer(minLength: 4)
            if let undoLabel = toast.undoLabel, let undoAction = toast.undoAction {
                Button(undoLabel) {
                    app.dismissToast()
                    Task { await undoAction() }
                }
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(WeeklyIssuePalette.blue)
            }
            Button {
                app.dismissToast()
            } label: {
                Image(systemName: "xmark")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(WeeklyIssuePalette.inkSecondary(scheme))
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
        .background(WeeklyIssuePalette.surface(scheme))
        .overlay(
            RoundedRectangle(cornerRadius: 2)
                .stroke(WeeklyIssuePalette.ink(scheme).opacity(0.6), lineWidth: 1)
        )
    }
}

struct MainTabView: View {
    @Environment(AppState.self) private var app

    var body: some View {
        TabView {
            InboxView()
                .tabItem {
                    Label("Inbox", systemImage: "newspaper")
                }
                .badge(app.unreadInboxCount)

            LibraryView()
                .tabItem {
                    Label("Library", systemImage: "books.vertical")
                }

            DiscoverView()
                .tabItem {
                    Label("Discover", systemImage: "magnifyingglass")
                }

            DownloadsView()
                .tabItem {
                    Label("Offline", systemImage: "arrow.down.circle")
                }
                .badge(app.pendingOutboxCount)

            SettingsView()
                .tabItem {
                    Label("Settings", systemImage: "gearshape")
                }
        }
        .tint(WeeklyIssuePalette.blue)
    }
}
#endif
