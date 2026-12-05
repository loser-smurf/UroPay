// uropay-speech: one spoken command to text with Apple's on-device recognizer (ADR 0030).
//
//   uropay-speech --locale ru-RU|en-US [--context WORD]... < command.wav
//
// - Reads one 16-bit PCM mono WAV from stdin (as UroPay builds it in memory); the audio is
//   never written to disk and never leaves the Mac: `requiresOnDeviceRecognition` is set,
//   and a recognizer without on-device support is refused instead of falling back to Apple's
//   servers.
// - `--context` words (contact names, «свапни», «USDC») bias recognition towards them.
// - Answers one JSON line on stdout: {"text": "...", "alternatives": ["...", ...]} (the next
//   best readings, when there are any) or {"error": "<kind>"}. Exit code 0
//   only with text. Kinds: usage, input, denied, unavailable, no_speech, failed, timeout.
// - Holds no key and reads nothing but stdin. Swift, so Rust needs no `unsafe` for Apple's
//   Speech framework.
import AVFoundation
import Foundation
import Speech

/// Largest accepted WAV: UroPay caps one command at 15 s of 16-bit audio.
let maxInputBytes = 4 * 1024 * 1024 + 4096
/// Longest wait for the user to answer the permission dialog, and for one recognition.
let authorizationTimeout: TimeInterval = 60
let recognitionTimeout: TimeInterval = 20

func answer(_ object: [String: Any], code: Int32) -> Never {
    if let data = try? JSONSerialization.data(withJSONObject: object),
       let line = String(data: data, encoding: .utf8) {
        print(line)
    }
    exit(code)
}

func fail(_ kind: String) -> Never {
    answer(["error": kind], code: 1)
}

/// Runs the main run loop until `done()` or the deadline; false on timeout.
func wait(until done: () -> Bool, seconds: TimeInterval) -> Bool {
    let deadline = Date().addingTimeInterval(seconds)
    while !done() {
        if Date() > deadline { return false }
        RunLoop.current.run(until: Date().addingTimeInterval(0.02))
    }
    return true
}

// --- Arguments ------------------------------------------------------------------------------
var localeName: String?
var context: [String] = []
var arguments = CommandLine.arguments.dropFirst().makeIterator()
while let argument = arguments.next() {
    switch argument {
    case "--locale": localeName = arguments.next()
    case "--context":
        if let word = arguments.next(), !word.isEmpty, word.count <= 64, context.count < 300 {
            context.append(word)
        }
    default: fail("usage")
    }
}
guard let localeName, ["ru-RU", "en-US"].contains(localeName) else { fail("usage") }

// --- WAV from stdin ---------------------------------------------------------------------------
let input = FileHandle.standardInput.readDataToEndOfFile()
guard input.count > 44, input.count <= maxInputBytes else { fail("input") }
let bytes = [UInt8](input)

func u16(_ at: Int) -> Int { Int(bytes[at]) | Int(bytes[at + 1]) << 8 }
func u32(_ at: Int) -> Int { u16(at) | u16(at + 2) << 16 }

guard bytes[0..<4] == [0x52, 0x49, 0x46, 0x46], bytes[8..<12] == [0x57, 0x41, 0x56, 0x45] else {
    fail("input")
}
var offset = 12
var sampleRate = 0
var channels = 0
var bits = 0
var pcm: ArraySlice<UInt8>?
while offset + 8 <= bytes.count {
    let id = String(bytes: bytes[offset..<offset + 4], encoding: .ascii) ?? ""
    let size = u32(offset + 4)
    let body = offset + 8
    guard body + size <= bytes.count || id == "data" else { fail("input") }
    if id == "fmt " && size >= 16 {
        channels = u16(body + 2)
        sampleRate = u32(body + 4)
        bits = u16(body + 14)
    } else if id == "data" {
        pcm = bytes[body..<min(body + size, bytes.count)]
        break
    }
    offset = body + size + (size & 1)
}
guard let pcm, channels == 1, bits == 16, (8_000...48_000).contains(sampleRate) else {
    fail("input")
}

let frames = pcm.count / 2
guard frames > 0,
      let format = AVAudioFormat(standardFormatWithSampleRate: Double(sampleRate), channels: 1),
      let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(frames)),
      let samples = buffer.floatChannelData?[0]
else { fail("input") }
let start = pcm.startIndex
for frame in 0..<frames {
    let low = UInt16(pcm[start + 2 * frame])
    let high = UInt16(pcm[start + 2 * frame + 1])
    samples[frame] = Float(Int16(bitPattern: low | high << 8)) / 32768.0
}
buffer.frameLength = AVAudioFrameCount(frames)

// --- Permission ------------------------------------------------------------------------------
var status = SFSpeechRecognizer.authorizationStatus()
if status == .notDetermined {
    var answered = false
    SFSpeechRecognizer.requestAuthorization { granted in
        status = granted
        answered = true
    }
    if !wait(until: { answered }, seconds: authorizationTimeout) { fail("denied") }
}
guard status == .authorized else { fail("denied") }

// --- Recognition, on this Mac only -------------------------------------------------------------
guard let recognizer = SFSpeechRecognizer(locale: Locale(identifier: localeName)),
      recognizer.isAvailable, recognizer.supportsOnDeviceRecognition
else { fail("unavailable") }

let request = SFSpeechAudioBufferRecognitionRequest()
request.requiresOnDeviceRecognition = true
request.shouldReportPartialResults = false
request.contextualStrings = context
if #available(macOS 13.0, *) {
    request.addsPunctuation = false
}
request.append(buffer)
request.endAudio()

var text: String?
var alternatives: [String] = []
var failure: String?
let task = recognizer.recognitionTask(with: request) { result, error in
    if let result, result.isFinal {
        text = result.bestTranscription.formattedString
        // The next best readings: «zero point zero one ether» may be «0.018» first and
        // «0.01 ether» second; UroPay picks the one the Vosk reading confirms.
        alternatives = result.transcriptions.dropFirst().prefix(4).map(\.formattedString)
    } else if let error {
        let code = (error as NSError).code
        // 1110: no speech detected.
        failure = code == 1110 ? "no_speech" : "failed"
    }
}
if !wait(until: { text != nil || failure != nil }, seconds: recognitionTimeout) {
    task.cancel()
    fail("timeout")
}
if let text, !text.trimmingCharacters(in: .whitespaces).isEmpty {
    var object: [String: Any] = ["text": text]
    if !alternatives.isEmpty { object["alternatives"] = alternatives }
    answer(object, code: 0)
}
fail(failure ?? "no_speech")
