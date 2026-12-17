#if canImport(SwiftUI)
import SwiftUI
import WebFictionCore

struct LoginView: View {
    @Environment(AppState.self) private var app
    @Environment(\.colorScheme) private var scheme

    @State private var serverURL: String = ""
    @State private var username: String = ""
    @State private var password: String = ""
    @State private var tokenMode: Bool = false
    @State private var bearerToken: String = ""
    @State private var busy: Bool = false
    @State private var errorMessage: String?

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                VStack(alignment: .leading, spacing: 8) {
                    Text("webfictionpoller")
                        .font(.system(size: 28, weight: .black))
                        .foregroundStyle(WeeklyIssuePalette.ink(scheme))
                    DoubleRule()
                }
                .padding(.top, 32)

                VStack(alignment: .leading, spacing: 4) {
                    Text("Sign in")
                        .font(.title2.bold())
                        .foregroundStyle(WeeklyIssuePalette.ink(scheme))
                    Text("The current issue is waiting.")
                        .font(.subheadline)
                        .foregroundStyle(WeeklyIssuePalette.inkSecondary(scheme))
                }

                if let errorMessage {
                    NoticeBanner(tone: .failure, message: errorMessage)
                }

                Picker("Method", selection: $tokenMode) {
                    Text("Account").tag(false)
                    Text("API Token").tag(true)
                }
                .pickerStyle(.segmented)

                VStack(alignment: .leading, spacing: 14) {
                    fieldGroup("Server URL") {
                        TextField("https://wp.demonstrated.dev", text: $serverURL)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .keyboardType(.URL)
                    }

                    if tokenMode {
                        fieldGroup("Bearer token (wfp_…)") {
                            SecureField("wfp_...", text: $bearerToken)
                                .textInputAutocapitalization(.never)
                                .autocorrectionDisabled()
                        }
                    } else {
                        fieldGroup("Username") {
                            TextField("owner", text: $username)
                                .textInputAutocapitalization(.never)
                                .autocorrectionDisabled()
                                .textContentType(.username)
                        }

                        fieldGroup("Password") {
                            SecureField("Password", text: $password)
                                .textContentType(.password)
                        }
                    }
                }

                Button {
                    Task { await submit() }
                } label: {
                    HStack {
                        Spacer()
                        Text(busy ? "Signing in…" : "Sign in")
                            .font(.headline)
                        Spacer()
                    }
                    .padding(.vertical, 13)
                    .background(WeeklyIssuePalette.ink(scheme))
                    .foregroundStyle(WeeklyIssuePalette.ground(scheme))
                    .clipShape(RoundedRectangle(cornerRadius: 2))
                }
                .disabled(busy || !canSubmit)
                .opacity(canSubmit ? 1 : 0.5)
            }
            .padding(.horizontal, 20)
            .padding(.bottom, 40)
            .frame(maxWidth: 460)
            .frame(maxWidth: .infinity)
        }
        .background(WeeklyIssuePalette.ground(scheme).ignoresSafeArea())
        .onAppear {
            if serverURL.isEmpty { serverURL = app.serverURLString }
        }
    }

    private var canSubmit: Bool {
        guard !serverURL.trimmingCharacters(in: .whitespaces).isEmpty else { return false }
        if tokenMode {
            return !bearerToken.trimmingCharacters(in: .whitespaces).isEmpty
        }
        return !username.trimmingCharacters(in: .whitespaces).isEmpty && !password.isEmpty
    }

    private func fieldGroup<Content: View>(_ label: String, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(label)
                .font(.caption.weight(.semibold))
                .foregroundStyle(WeeklyIssuePalette.inkSecondary(scheme))
            content()
                .padding(.horizontal, 12)
                .padding(.vertical, 11)
                .background(WeeklyIssuePalette.surface(scheme))
                .overlay(
                    RoundedRectangle(cornerRadius: 2)
                        .stroke(WeeklyIssuePalette.rule(scheme), lineWidth: 1)
                )
        }
    }

    private func submit() async {
        busy = true
        errorMessage = nil
        defer { busy = false }
        do {
            if tokenMode {
                try await app.loginWithToken(serverURL: serverURL, token: bearerToken)
            } else {
                try await app.login(serverURL: serverURL, username: username, password: password)
            }
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}
#endif
