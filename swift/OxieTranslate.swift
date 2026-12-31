// Translates with the languages of macOS, on this Mac. Translation can only be used from Swift.

import Foundation
import NaturalLanguage
import Translation

/// Turn, kind, place in the list, text.
public typealias Translated = @Sendable @convention(c) (UInt64, Int32, Int32, UnsafePointer<CChar>) -> Void

private let lock = NSLock()
nonisolated(unsafe) private var running: [UInt64: Task<Void, Never>] = [:]

private func start(_ turn: UInt64, _ work: @escaping @Sendable () async -> Void) {
    // Held until the task is in the list, so that it cannot be taken out before.
    lock.withLock {
        running[turn] = Task.detached(priority: .userInitiated) {
            await work()
            lock.withLock { _ = running.removeValue(forKey: turn) }
        }
    }
}

/// Languages that differ only by country are the same, apart from Chinese scripts.
private func isSame(_ a: Locale.Language, _ b: Locale.Language) -> Bool {
    let (a, b) = (Locale.Language(identifier: a.maximalIdentifier), Locale.Language(identifier: b.maximalIdentifier))
    return a.languageCode == b.languageCode && a.script == b.script
}

@available(macOS 26.0, *)
private func offered() async -> [Locale.Language] {
    var out: [Locale.Language] = []
    // Short names first, as they stand for a language in general.
    let all = await LanguageAvailability().supportedLanguages
    for l in all.sorted(by: { ($0.minimalIdentifier.count, $0.minimalIdentifier) < ($1.minimalIdentifier.count, $1.minimalIdentifier) }) {
        if l.minimalIdentifier == "pt-PT" || !out.contains(where: { isSame($0, l) }) { out.append(l) }
    }
    return out
}

private func name(_ l: Locale.Language) -> String {
    let full = ["zh": "zh-Hans", "zh-TW": "zh-Hant", "pt": "pt-BR", "pt-PT": "pt-PT"][l.minimalIdentifier]
    let id = full ?? l.languageCode?.identifier ?? l.minimalIdentifier
    return Locale.current.localizedString(forIdentifier: id) ?? id
}

/// Answers once with a line for each language: what it is called here, a tab, and its name.
@_cdecl("oxie_translate_languages")
public func languages(_ turn: UInt64, _ answer: @escaping Translated) {
    guard #available(macOS 26.0, *) else { return }
    start(turn) {
        let lines = await offered().map { "\($0.minimalIdentifier)\t\(name($0))" }
        answer(turn, 1, 0, lines.joined(separator: "\n"))
    }
}

/// Translates `count` texts into the language `to`, or if that is empty into the first language of
/// the user that the texts are not in. `answer` hears of kind 2 (the language that was picked) and
/// 0 (one text), and in the end of one of 1 (done), 3 (already in that language), 4 (it has to be
/// downloaded first), 5 (this pair is not possible), 6 (no language to pick) or 7 (another error).
@_cdecl("oxie_translate")
public func translate(
    _ turn: UInt64, _ to: UnsafePointer<CChar>, _ texts: UnsafePointer<UnsafePointer<CChar>>, _ count: Int32,
    _ answer: @escaping Translated
) {
    guard #available(macOS 26.0, *) else { return answer(turn, 7, 0, "") }
    let (to, texts) = (String(cString: to), (0..<Int(count)).map { String(cString: texts[$0]) })
    start(turn) {
        let say: @Sendable (Int32, Int32, String) -> Void = { if !Task.isCancelled { answer(turn, $0, $1, $2) } }
        let reader = NLLanguageRecognizer()
        reader.processString(texts.joined(separator: "\n"))
        guard let found = reader.dominantLanguage else { return say(5, 0, "") }
        let source = Locale.Language(identifier: found.rawValue)
        var target = Locale.Language(identifier: to)
        if to.isEmpty {
            let offers = await offered()
            let mine = Locale.preferredLanguages.map { Locale.Language(identifier: $0) }.filter { !isSame($0, source) }
            guard let pick = mine.lazy.compactMap({ l in offers.first { isSame($0, l) } }).first else {
                return say(6, 0, name(source))
            }
            target = pick
            say(2, 0, pick.minimalIdentifier)
        }
        if isSame(source, target) { return say(3, 0, name(source)) }
        do {
            let session: TranslationSession
            var status = await LanguageAvailability().status(from: source, to: target)
            if #available(macOS 26.4, *) {
                // This one is much faster, but its languages are often not on the Mac.
                let quick = await LanguageAvailability(preferredStrategy: .lowLatency).status(from: source, to: target)
                if quick == .installed {
                    status = .installed
                    session = TranslationSession(installedSource: source, target: target, preferredStrategy: .lowLatency)
                } else {
                    session = TranslationSession(installedSource: source, target: target)
                }
            } else {
                session = TranslationSession(installedSource: source, target: target)
            }
            if status != .installed { return say(status == .supported ? 4 : 5, 0, name(source)) }
            var problem: Error?
            var some = false
            for (i, text) in texts.enumerated() {
                if Task.isCancelled { return }
                do {
                    say(0, Int32(i), try await session.translate(text).targetText)
                    some = true
                } catch TranslationError.nothingToTranslate {
                    say(0, Int32(i), text)
                } catch TranslationError.notInstalled {
                    throw TranslationError.notInstalled
                } catch {
                    // One text that does not work must not hold up the others.
                    problem = error
                }
            }
            if let problem, !some { throw problem }
            say(1, 0, "")
        } catch TranslationError.notInstalled {
            say(4, 0, name(source))
        } catch {
            say(7, 0, String(describing: error))
        }
    }
}

@_cdecl("oxie_translate_stop")
public func stopTranslating(_ turn: UInt64) {
    lock.withLock { running.removeValue(forKey: turn) }?.cancel()
}
