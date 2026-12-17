#if canImport(SwiftUI) && canImport(AVFoundation)
import AVFoundation
import SwiftUI

struct NowPlayingBar: View {
    @ObservedObject var tts: TTSManager
    @Binding var isPresented: Bool
    var theme: ReaderTheme

    @State private var isExpanded = false
    @State private var showVoicePicker = false
    @State private var scrubIndex: Double = 0
    @State private var isScrubbing = false

    var body: some View {
        Group {
            if isExpanded { expandedPanel } else { miniBar }
        }
        .foregroundStyle(theme.swiftFG)
        .background(theme.swiftBarBG)
        .overlay(
            RoundedRectangle(cornerRadius: 4)
                .stroke(Color(hex: 0x3A352D), lineWidth: 1)
        )
        .clipShape(RoundedRectangle(cornerRadius: 4))
        .padding(.horizontal, 12)
        .padding(.bottom, 8)
        .animation(.easeOut(duration: 0.2), value: isExpanded)
    }

    private var progressFraction: Double {
        let total = max(1, Double(tts.totalSentences - 1))
        if isScrubbing { return scrubIndex / total }
        return Double(max(0, tts.currentSentenceIndex)) / total
    }

    private var miniBar: some View {
        VStack(spacing: 6) {
            HStack(spacing: 8) {
                Text("\(max(0, tts.currentSentenceIndex) + 1)")
                    .font(.caption2.monospacedDigit())
                    .foregroundStyle(theme.swiftSecondary)
                scrubBar(thumbSize: 12, trackHeight: 20)
                Text("\(max(1, tts.totalSentences))")
                    .font(.caption2.monospacedDigit())
                    .foregroundStyle(theme.swiftSecondary)
            }
            HStack(spacing: 18) {
                ctrlBtn("gobackward.15", disabled: tts.currentSentenceIndex <= 0) { tts.skipBackward() }
                Button { tts.togglePlayPause() } label: {
                    Image(systemName: tts.isPaused ? "play.circle.fill" : "pause.circle.fill")
                        .font(.system(size: 34))
                        .foregroundStyle(theme.swiftFG)
                }
                ctrlBtn("goforward.15", disabled: tts.currentSentenceIndex >= tts.totalSentences - 1) { tts.skipForward() }
                Spacer()
                Text(String(format: "%.1fx", tts.rate))
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(theme.swiftSecondary)
                Button { isExpanded = true } label: {
                    Image(systemName: "chevron.up").foregroundStyle(theme.swiftSecondary)
                }
                Button { stop() } label: {
                    Image(systemName: "xmark.circle.fill").foregroundStyle(theme.swiftSecondary)
                }
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    private var expandedPanel: some View {
        VStack(spacing: 12) {
            HStack {
                Text("Audiobook").font(.headline)
                Spacer()
                Button { isExpanded = false } label: {
                    Image(systemName: "chevron.down").foregroundStyle(theme.swiftSecondary)
                }
                Button { stop() } label: {
                    Image(systemName: "xmark.circle.fill").foregroundStyle(theme.swiftSecondary)
                }
            }

            HStack(spacing: 8) {
                Text("\(max(0, tts.currentSentenceIndex) + 1)")
                    .font(.caption2.monospacedDigit())
                    .foregroundStyle(theme.swiftSecondary)
                scrubBar(thumbSize: 14, trackHeight: 24)
                Text("\(max(1, tts.totalSentences))")
                    .font(.caption2.monospacedDigit())
                    .foregroundStyle(theme.swiftSecondary)
            }

            HStack(spacing: 30) {
                ctrlBtn("gobackward.15", disabled: tts.currentSentenceIndex <= 0) { tts.skipBackward() }
                Button { tts.togglePlayPause() } label: {
                    Image(systemName: tts.isPaused ? "play.circle.fill" : "pause.circle.fill")
                        .font(.system(size: 42))
                        .foregroundStyle(theme.swiftFG)
                }
                ctrlBtn("goforward.15", disabled: tts.currentSentenceIndex >= tts.totalSentences - 1) { tts.skipForward() }
            }

            Divider()

            VStack(spacing: 4) {
                HStack {
                    Text("Speed").font(.subheadline)
                    Spacer()
                    Text(String(format: "%.1fx", tts.rate))
                        .font(.subheadline.monospacedDigit())
                        .foregroundStyle(theme.swiftSecondary)
                }
                Slider(
                    value: Binding(get: { Double(tts.rate) }, set: { tts.rate = Float($0) }),
                    in: 0.5...3.0,
                    step: 0.1
                )
                .tint(theme.swiftAccent)
            }

            HStack {
                Text("Sleep timer").font(.subheadline)
                Spacer()
                Picker("Sleep timer", selection: Binding(get: { tts.sleepTimer }, set: { tts.setSleepTimer($0) })) {
                    ForEach(SleepTimerOption.allCases, id: \.self) { opt in
                        Text(opt.label).tag(opt)
                    }
                }
                .pickerStyle(.menu)
            }

            Toggle("Highlight sentence", isOn: $tts.highlightingEnabled).font(.subheadline).tint(theme.swiftAccent)
            Toggle("Auto-scroll", isOn: $tts.autoScrollEnabled).font(.subheadline).tint(theme.swiftAccent)
            Toggle("Auto-continue next chapter", isOn: $tts.autoContinue).font(.subheadline).tint(theme.swiftAccent)

            Button { showVoicePicker = true } label: {
                HStack {
                    Label("Voice", systemImage: "person.wave.2").font(.subheadline)
                    Spacer()
                    Text(tts.currentVoice()?.name ?? "System Default")
                        .font(.subheadline)
                        .foregroundStyle(theme.swiftSecondary)
                        .lineLimit(1)
                    Image(systemName: "chevron.right").font(.caption).foregroundStyle(theme.swiftSecondary)
                }
            }
            .buttonStyle(.plain)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 14)
        .sheet(isPresented: $showVoicePicker) {
            NavigationStack { VoicePickerView(tts: tts) }
        }
    }

    @ViewBuilder
    private func scrubBar(thumbSize: CGFloat, trackHeight: CGFloat) -> some View {
        GeometryReader { geo in
            ZStack(alignment: .leading) {
                Capsule().fill(theme.swiftSecondary.opacity(0.35)).frame(height: 3)
                Capsule().fill(theme.swiftAccent)
                    .frame(width: max(0, geo.size.width * progressFraction), height: 3)
                Circle().fill(theme.swiftAccent)
                    .frame(width: thumbSize, height: thumbSize)
                    .offset(x: max(0, min(geo.size.width - thumbSize, geo.size.width * progressFraction - thumbSize / 2)))
            }
            .frame(height: trackHeight)
            .contentShape(Rectangle())
            .gesture(
                DragGesture(minimumDistance: 0)
                    .onChanged { v in
                        isScrubbing = true
                        let frac = max(0, min(1, v.location.x / max(1, geo.size.width)))
                        scrubIndex = frac * Double(max(1, tts.totalSentences - 1))
                    }
                    .onEnded { _ in
                        isScrubbing = false
                        tts.jumpTo(index: Int(scrubIndex))
                    }
            )
        }
        .frame(height: trackHeight)
    }

    private func ctrlBtn(_ icon: String, disabled: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: icon)
                .font(.title3)
                .foregroundStyle(disabled ? theme.swiftSecondary.opacity(0.4) : theme.swiftFG)
        }
        .disabled(disabled)
    }

    private func stop() {
        tts.stopSpeaking()
        isPresented = false
    }
}

struct VoicePickerView: View {
    @ObservedObject var tts: TTSManager
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        List {
            Section {
                ForEach(tts.voices, id: \.identifier) { voice in
                    Button {
                        tts.setVoice(voice)
                        dismiss()
                    } label: {
                        HStack {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(voice.name).foregroundStyle(.primary)
                                Text(voice.language).font(.caption).foregroundStyle(.secondary)
                            }
                            Spacer()
                            if voice.quality == .premium {
                                Text("Premium").font(.caption2.bold())
                                    .padding(.horizontal, 6).padding(.vertical, 2)
                                    .background(WeeklyIssuePalette.vermilion.opacity(0.18))
                                    .foregroundStyle(WeeklyIssuePalette.vermilion)
                            } else if voice.quality == .enhanced {
                                Text("Enhanced").font(.caption2.bold())
                                    .padding(.horizontal, 6).padding(.vertical, 2)
                                    .background(WeeklyIssuePalette.blue.opacity(0.18))
                                    .foregroundStyle(WeeklyIssuePalette.blue)
                            }
                            if tts.currentVoice()?.identifier == voice.identifier {
                                Image(systemName: "checkmark").foregroundStyle(WeeklyIssuePalette.blue)
                            }
                        }
                    }
                }
            } footer: {
                Text("Download higher-quality voices (such as Ava Premium) in iOS Settings → Accessibility → Spoken Content → Voices.")
            }
        }
        .navigationTitle("Voice")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .confirmationAction) {
                Button("Done") { dismiss() }
            }
        }
    }
}
#endif
