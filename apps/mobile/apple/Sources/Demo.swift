import Foundation

/// Where the store lives. The review account, and DEBUG builds launched with `-LagomDemo`, open a seeded
/// fixture store instead (the desktop's `LAGOM_DEMO=1`), never the real one, and skip network sync.
enum Storage {
    /// The mock store is emptied once per launch, not on every `directory()` call (a background wake calls it too).
    nonisolated(unsafe) private static var mockSeeded = false
    /// Add account signed in with the review address (`isReviewAddress`). Kept across launches until the demo
    /// account is removed; the real store and the Keychain stay as they were.
    static var review: Bool {
        get { UserDefaults.standard.bool(forKey: "lagom.reviewDemo") }
        set { UserDefaults.standard.set(newValue, forKey: "lagom.reviewDemo") }
    }
    /// A real account in the fixture store would save its password and then never sync.
    static let reviewOnly = "This is the demo account. Remove it in Settings to add your own."
    static var demo: Bool {
        #if DEBUG
        if ProcessInfo.processInfo.arguments.contains("-LagomDemo") { return true }
        #endif
        return review
    }

    /// DEBUG builds launched with `-LagomIntroChoose` open the intro on Choose account, for screenshots without taps.
    static var introChoose: Bool {
        #if DEBUG
        ProcessInfo.processInfo.arguments.contains("-LagomIntroChoose")
        #else
        false
        #endif
    }

    /// DEBUG builds launched with `-LagomDemoSettings list|account` open Settings, or its first account's page, for screenshots without taps.
    static var settingsScreen: String? {
        #if DEBUG
        UserDefaults.standard.string(forKey: "LagomDemoSettings")
        #else
        nil
        #endif
    }

    /// DEBUG builds launched with `-LagomDemoCompose quote` open a reply to the demo's HTML mail, its quote open.
    static var composeScreen: String? {
        #if DEBUG
        demo ? UserDefaults.standard.string(forKey: "LagomDemoCompose") : nil
        #else
        nil
        #endif
    }

    /// DEBUG builds launched with `-LagomDemoNewEvent empty|filled|saved` open Calendar's New event sheet, filled in,
    /// or filled in and saved, for screenshots without taps.
    static var newEventScreen: String? {
        #if DEBUG
        demo ? UserDefaults.standard.string(forKey: "LagomDemoNewEvent") : nil
        #else
        nil
        #endif
    }

    /// DEBUG builds launched with `-LagomDemoCalendarView Day|Week|Month` open Calendar's view on that one, for screenshots without taps.
    /// A raw name: CI compiles this file without `PlannerModel.swift`.
    static var calendarView: String? {
        #if DEBUG
        demo ? UserDefaults.standard.string(forKey: "LagomDemoCalendarView") : nil
        #else
        nil
        #endif
    }

    /// DEBUG `-LagomDemo -LagomMockSignIn ok|cancel|error`: the intro on an empty store, and "Continue with Google"
    /// without its page (Microsoft stays real): ok adds the demo's accounts, cancel is a closed page, error a failed exchange.
    static var mockSignIn: String? {
        #if DEBUG
        demo ? UserDefaults.standard.string(forKey: "LagomMockSignIn") : nil
        #else
        nil
        #endif
    }

    static func directory() throws -> URL {
        if mockSignIn != nil {
            let directory = FileManager.default.temporaryDirectory.appendingPathComponent("LagomMockSignIn", isDirectory: true)
            // Each launch starts before sign-in; the mock seeds the accounts. A store that will not go must not
            // stand in for an empty one, so only "not there" is ignored.
            if !mockSeeded {
                do { try FileManager.default.removeItem(at: directory) } catch CocoaError.fileNoSuchFile {}
                mockSeeded = true
            }
            return directory
        }
        if demo {
            // `-LagomDemoCalendar google|granted|none`: Calendar's empty states, for screenshots.
            let calendar = UserDefaults.standard.string(forKey: "LagomDemoCalendar")
            let directory = FileManager.default.temporaryDirectory.appendingPathComponent("LagomDemo" + (calendar ?? ""), isDirectory: true)
            if let calendar {
                try? FileManager.default.removeItem(at: directory)
                try seedDemoWithoutCalendar(dataDir: directory.path, state: calendar)
            } else { try seedDemo(dataDir: directory.path) }
            return directory
        }
        return try FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
            .appendingPathComponent("Lagom", isDirectory: true)
    }
}
