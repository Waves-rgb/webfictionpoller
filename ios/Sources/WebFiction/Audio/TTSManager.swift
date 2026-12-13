#if canImport(AVFoundation) && canImport(MediaPlayer) && canImport(UIKit)
import AVFoundation
import Foundation
import MediaPlayer
import UIKit

enum SleepTimerOption: Int, CaseIterable, Sendable {
    case off = 0
    case min15 = 15
    case min30 = 30
    case min60 = 60
    case endOfChapter = -1

    var label: String {
        switch self {
        case .off: "Off"
        case .min15: "15 min"
        case .min30: "30 min"
        case .min60: "60 min"
        case .endOfChapter: "End of chapter"
        }
    }
}

/// Full audiobook-grade TTS engine wrapping AVSpeechSynthesizer with:
/// - Background audio session (`UIBackgroundModes: audio`)
/// - Lock Screen & Control Center controls (`MPNowPlayingInfoCenter` + `MPRemoteCommandCenter`)
/// - Premium/Enhanced voice ranking (defaults to Ava Premium when installed)
/// - Sleep timer, speed 0.5x–3.0x, auto-continue to next chapter, DOM highlight callbacks
@MainActor
final class TTSManager: NSObject, ObservableObject {
    static let shared = TTSManager()

    private let synthesizer = AVSpeechSynthesizer()
    private var sentences: [String] = []
    private var currentIndex = 0
    private var sleepTask: Task<Void, Never>?
    private var stopAtEndOfChapter = false

    @Published var voices: [AVSpeechSynthesisVoice] = []
    @Published var isSpeaking = false
    @Published var isPaused = false
    @Published var currentSentenceIndex = -1
    @Published var currentSentenceText = ""
    @Published var totalSentences = 0
    @Published var nowPlayingTitle = ""
    @Published var nowPlayingWork = ""
    @Published var sleepTimer: SleepTimerOption = .off

    @Published var rate: Float = Float(UserDefaults.standard.object(forKey: "tts_rate") as? Double ?? 1.0) {
        didSet { UserDefaults.standard.set(Double(rate), forKey: "tts_rate") }
    }
    @Published var autoContinue: Bool = UserDefaults.standard.bool(forKey: "tts_auto_continue") {
        didSet { UserDefaults.standard.set(autoContinue, forKey: "tts_auto_continue") }
    }
    @Published var highlightingEnabled: Bool = (UserDefaults.standard.object(forKey: "tts_highlight") as? Bool ?? true) {
        didSet { UserDefaults.standard.set(highlightingEnabled, forKey: "tts_highlight") }
    }
    @Published var autoScrollEnabled: Bool = (UserDefaults.standard.object(forKey: "tts_autoscroll") as? Bool ?? true) {
        didSet { UserDefaults.standard.set(autoScrollEnabled, forKey: "tts_autoscroll") }
    }
    @Published var selectedVoiceID: String? = UserDefaults.standard.string(forKey: "tts_voice") {
        didSet { UserDefaults.standard.set(selectedVoiceID, forKey: "tts_voice") }
    }

    var onSentenceChanged: ((Int) -> Void)?
    var onChapterFinished: (() -> Void)?

    private override init() {
        super.init()
        synthesizer.delegate = self
        configureAudioSession()
        configureRemoteCommands()
        loadVoices()
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.0) { [weak self] in self?.loadVoices() }
        DispatchQueue.main.asyncAfter(deadline: .now() + 3.0) { [weak self] in self?.loadVoices() }
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(loadVoices),
            name: NSNotification.Name("AVSpeechSynthesisVoiceDidLoadVoices"),
            object: nil
        )
    }

    private func configureAudioSession() {
        let session = AVAudioSession.sharedInstance()
        try? session.setCategory(.playback, mode: .spokenAudio, options: [.allowBluetoothA2DP])
        try? session.setActive(true)
    }

    private func configureRemoteCommands() {
        let center = MPRemoteCommandCenter.shared()
        center.playCommand.isEnabled = true
        center.playCommand.addTarget { [weak self] _ in
            Task { @MainActor in self?.resumeSpeaking() }
            return .success
        }
        center.pauseCommand.isEnabled = true
        center.pauseCommand.addTarget { [weak self] _ in
            Task { @MainActor in self?.pauseSpeaking() }
            return .success
        }
        center.togglePlayPauseCommand.isEnabled = true
        center.togglePlayPauseCommand.addTarget { [weak self] _ in
            Task { @MainActor in self?.togglePlayPause() }
            return .success
        }
        center.skipForwardCommand.isEnabled = true
        center.skipForwardCommand.preferredIntervals = [15]
        center.skipForwardCommand.addTarget { [weak self] _ in
            Task { @MainActor in self?.skipForward() }
            return .success
        }
        center.skipBackwardCommand.isEnabled = true
        center.skipBackwardCommand.preferredIntervals = [15]
        center.skipBackwardCommand.addTarget { [weak self] _ in
            Task { @MainActor in self?.skipBackward() }
            return .success
        }
    }

    private func updateNowPlayingInfo() {
        var info: [String: Any] = [
            MPMediaItemPropertyTitle: nowPlayingTitle.isEmpty ? "Chapter" : nowPlayingTitle,
            MPMediaItemPropertyArtist: nowPlayingWork.isEmpty ? "webfictionpoller" : nowPlayingWork,
            MPNowPlayingInfoPropertyPlaybackRate: (isSpeaking && !isPaused) ? Double(rate) : 0.0,
            MPMediaItemPropertyPlaybackDuration: Double(max(1, totalSentences)),
            MPNowPlayingInfoPropertyElapsedPlaybackTime: Double(max(0, currentSentenceIndex)),
        ]
        if let img = UIImage(named: "AppIcon") {
            info[MPMediaItemPropertyArtwork] = MPMediaItemArtwork(boundsSize: img.size) { _ in img }
        }
        MPNowPlayingInfoCenter.default().nowPlayingInfo = info
    }

    @objc private func loadVoices() {
        let all = AVSpeechSynthesisVoice.speechVoices().filter { $0.language.hasPrefix("en") }
        voices = all.sorted {
            if $0.quality.rawValue != $1.quality.rawValue {
                return $0.quality.rawValue > $1.quality.rawValue
            }
            return $0.name < $1.name
        }
    }

    func currentVoice() -> AVSpeechSynthesisVoice? {
        if let id = selectedVoiceID, let v = AVSpeechSynthesisVoice(identifier: id) {
            return v
        }
        return voices.first { $0.name == "Ava" && $0.quality == .premium }
            ?? voices.first { $0.quality == .premium }
            ?? voices.first { $0.quality == .enhanced }
            ?? AVSpeechSynthesisVoice(language: "en-US")
    }

    func setVoice(_ voice: AVSpeechSynthesisVoice) {
        selectedVoiceID = voice.identifier
        if isSpeaking && !isPaused {
            synthesizer.stopSpeaking(at: .immediate)
            speakCurrent()
        }
    }

    func setSleepTimer(_ option: SleepTimerOption) {
        sleepTimer = option
        sleepTask?.cancel()
        sleepTask = nil
        stopAtEndOfChapter = (option == .endOfChapter)
        guard option.rawValue > 0 else { return }
        let seconds = UInt64(option.rawValue) * 60
        sleepTask = Task { [weak self] in
            try? await Task.sleep(nanoseconds: seconds * 1_000_000_000)
            guard !Task.isCancelled else { return }
            self?.pauseSpeaking()
            self?.sleepTimer = .off
        }
    }

    func startSpeaking(html: String, workTitle: String, chapterTitle: String, resumeAt: Int = 0) {
        configureAudioSession()
        synthesizer.stopSpeaking(at: .immediate)
        nowPlayingWork = workTitle
        nowPlayingTitle = chapterTitle
        let text = Self.htmlToPlainText(html)
        sentences = Self.splitIntoSentences(text)
        totalSentences = sentences.count
        currentIndex = min(max(0, resumeAt), max(0, sentences.count - 1))
        currentSentenceIndex = currentIndex
        currentSentenceText = ""
        isSpeaking = true
        isPaused = false
        speakCurrent()
    }

    func pauseSpeaking() {
        guard isSpeaking else { return }
        synthesizer.pauseSpeaking(at: .word)
        isPaused = true
        updateNowPlayingInfo()
    }

    func resumeSpeaking() {
        guard isSpeaking, isPaused else { return }
        configureAudioSession()
        synthesizer.continueSpeaking()
        isPaused = false
        updateNowPlayingInfo()
    }

    func stopSpeaking() {
        sleepTask?.cancel()
        sleepTask = nil
        sleepTimer = .off
        stopAtEndOfChapter = false
        synthesizer.stopSpeaking(at: .immediate)
        isSpeaking = false
        isPaused = false
        currentSentenceIndex = -1
        currentSentenceText = ""
        totalSentences = 0
        sentences.removeAll()
        currentIndex = 0
        MPNowPlayingInfoCenter.default().nowPlayingInfo = nil
    }

    func togglePlayPause() {
        if isPaused { resumeSpeaking() }
        else if isSpeaking { pauseSpeaking() }
    }

    func skipForward() {
        guard currentIndex < sentences.count - 1 else { return }
        synthesizer.stopSpeaking(at: .immediate)
        currentIndex += 1
        isPaused = false
        speakCurrent()
    }

    func skipBackward() {
        guard currentIndex > 0 else { return }
        synthesizer.stopSpeaking(at: .immediate)
        currentIndex -= 1
        isPaused = false
        speakCurrent()
    }

    func jumpTo(index: Int) {
        guard index >= 0, index < sentences.count else { return }
        synthesizer.stopSpeaking(at: .immediate)
        currentIndex = index
        isPaused = false
        speakCurrent()
    }

    private func speakCurrent() {
        guard currentIndex < sentences.count else {
            isSpeaking = false
            updateNowPlayingInfo()
            if stopAtEndOfChapter {
                stopAtEndOfChapter = false
                sleepTimer = .off
            } else {
                onChapterFinished?()
            }
            return
        }
        let sentence = sentences[currentIndex]
        currentSentenceIndex = currentIndex
        currentSentenceText = sentence
        onSentenceChanged?(currentIndex)
        updateNowPlayingInfo()

        let utterance = AVSpeechUtterance(string: sentence)
        utterance.voice = currentVoice()
        utterance.rate = min(AVSpeechUtteranceMaximumSpeechRate, max(AVSpeechUtteranceMinimumSpeechRate, AVSpeechUtteranceDefaultSpeechRate * rate))
        utterance.preUtteranceDelay = 0.04
        utterance.postUtteranceDelay = 0.12
        synthesizer.speak(utterance)
    }

    nonisolated static func htmlToPlainText(_ html: String) -> String {
        var t = html
        t = t.replacingOccurrences(of: "<style[^>]*>[\\s\\S]*?</style>", with: "", options: .regularExpression)
        t = t.replacingOccurrences(of: "<script[^>]*>[\\s\\S]*?</script>", with: "", options: .regularExpression)
        t = t.replacingOccurrences(of: "<br[^>]*>", with: " ", options: .regularExpression)
        t = t.replacingOccurrences(of: "</p>", with: " ", options: .regularExpression)
        t = t.replacingOccurrences(of: "</div>", with: " ", options: .regularExpression)
        t = t.replacingOccurrences(of: "<[^>]+>", with: "", options: .regularExpression)
        for (entity, char) in [
            ("&nbsp;", " "), ("&amp;", "&"), ("&lt;", "<"), ("&gt;", ">"),
            ("&quot;", "\""), ("&#39;", "'"), ("&rsquo;", "'"), ("&lsquo;", "'"),
            ("&rdquo;", "\""), ("&ldquo;", "\""), ("&mdash;", "—"), ("&ndash;", "–"), ("&hellip;", "…"),
        ] {
            t = t.replacingOccurrences(of: entity, with: char)
        }
        t = t.replacingOccurrences(of: "\\s+", with: " ", options: .regularExpression)
        return t.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    nonisolated static func splitIntoSentences(_ text: String) -> [String] {
        var result: [String] = []
        var current = ""
        for ch in text {
            current.append(ch)
            if ch == "." || ch == "!" || ch == "?" {
                let trimmed = current.trimmingCharacters(in: .whitespacesAndNewlines)
                if trimmed.count > 1 { result.append(trimmed) }
                current = ""
            }
        }
        let trimmed = current.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.count > 1 { result.append(trimmed) }
        return result.isEmpty ? [text] : result
    }
}

extension TTSManager: AVSpeechSynthesizerDelegate {
    nonisolated func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didFinish utterance: AVSpeechUtterance) {
        Task { @MainActor in
            guard self.isSpeaking else { return }
            self.currentIndex += 1
            self.speakCurrent()
        }
    }

    nonisolated func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didCancel utterance: AVSpeechUtterance) {}
}
#endif
