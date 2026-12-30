// Asks Apple's on-device model. FoundationModels can only be used from Swift, so this is a small
// library of its own. Oxie loads it when a question is asked, on macOS 26 or later.

import Foundation
import FoundationModels

public typealias Answer = @Sendable @convention(c) (UInt64, Int32, UnsafePointer<CChar>) -> Void

private let lock = NSLock()
nonisolated(unsafe) private var running: Task<Void, Never>?

/// 0: ready, 1: Apple Intelligence is off, 2: the model is still being fetched, 3: not on this Mac.
@_cdecl("oxie_ask_status")
public func status() -> Int32 {
    guard #available(macOS 26.0, *) else { return 3 }
    switch SystemLanguageModel.default.availability {
    case .available: return 0
    case .unavailable(.appleIntelligenceNotEnabled): return 1
    case .unavailable(.modelNotReady): return 2
    case .unavailable: return 3
    }
}

/// Calls `answer` with kind 0 and all of the text so far while it grows, and then once with
/// kind 1 (done), 2 (too long), 3 (declined), 4 (language not supported) or 5 (another error).
/// A question that is still being answered is dropped, and then no more is heard of it.
@_cdecl("oxie_ask")
public func ask(
    _ turn: UInt64, _ rules: UnsafePointer<CChar>, _ prompt: UnsafePointer<CChar>, _ answer: @escaping Answer
) {
    guard #available(macOS 26.0, *) else { return answer(turn, 5, "") }
    let (rules, prompt) = (String(cString: rules), String(cString: prompt))
    let task = Task.detached(priority: .userInitiated) {
        do {
            // The text is the user's own document, which may be about anything.
            let model = SystemLanguageModel(guardrails: .permissiveContentTransformations)
            let session = LanguageModelSession(model: model, instructions: rules)
            let options = GenerationOptions(temperature: 0.2, maximumResponseTokens: 900)
            var last = ""
            for try await part in session.streamResponse(to: prompt, options: options) {
                if Task.isCancelled { return }
                last = part.content
                answer(turn, 0, last)
            }
            if !Task.isCancelled { answer(turn, 1, last) }
        } catch {
            if Task.isCancelled { return }
            // The names of the errors differ between macOS 26 and 27.
            let what = String(describing: error).lowercased()
            let kind: Int32 =
                if what.contains("context") && (what.contains("exceed") || what.contains("size")) { 2 }
                else if what.contains("guardrail") || what.contains("refus") { 3 }
                else if what.contains("language") && what.contains("unsupported") { 4 }
                else { 5 }
            answer(turn, kind, error.localizedDescription)
        }
    }
    lock.withLock {
        running?.cancel()
        running = task
    }
}

@_cdecl("oxie_ask_stop")
public func stop() {
    lock.withLock {
        running?.cancel()
        running = nil
    }
}
