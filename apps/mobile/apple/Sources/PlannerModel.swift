import Foundation
import Observation
import UIKit

/// Today, Todo, Calendar and mailbox counts. Core owns the task and event rules; this holds what the pages show.
@MainActor @Observable
final class PlannerModel {
    var core: LagomCore?
    var today: TodaySummary?
    var lists: [TodoList] = []
    /// Each list's tasks, open first, as core orders them.
    var todos: [Int64: [Todo]] = [:]
    var agenda: [AgendaItem] = []
    /// Calendar's Day, Week or Month. A phone opens on Day and an iPad on Week, as they did before Month.
    var span: CalendarSpan = Storage.calendarView.flatMap(CalendarSpan.init(rawValue:)) ?? (UIDevice.current.userInterfaceIdiom == .pad ? .week : .day)
    /// The day Calendar is on: Day's day, a day in Week's week or Month's month.
    // shortcut: a time zone change keeps the old midnight's instant until Today is tapped; re-anchor on NSSystemTimeZoneDidChange if travellers report it.
    var anchor = Calendar.current.startOfDay(for: Date())
    /// The first loaded day; `range` holds the events of the `span.days` days from it.
    var rangeStart: Date { span.start(anchor) }
    var range: [AgendaItem] = []
    /// The first day and day count `range` holds, set only by a load that succeeded, so a failed one is tried again.
    @ObservationIgnored private var loaded: (start: Date, days: Int)?
    var calendarConnected = false
    /// Google accounts that still need calendar access: Calendar and Today offer it.
    var calendarAccess: [MailAccount] = []
    /// A Google account allows calendar access; until its first fetch Calendar waits for the sync.
    var calendarGranted = false
    /// Google accounts with Calendar but without Google Tasks: To-do offers Tasks again.
    var tasksAccess: [MailAccount] = []
    /// Writable Google calendars; New event shows only when there is one. The demo has the Mac's "Demo calendar".
    var eventCalendars: [EventCalendar] = []
    /// The device's calendars, in builds without Google sign-in. With it, Google's sign-in buttons stay hidden.
    var device: (any DeviceCalendar)? {
        didSet {
            deviceAccess = device?.access
            // Already allowed: Calendar opens on the week, not on an empty state, while the first load runs.
            if deviceAccess == .granted { calendarConnected = true }
        }
    }
    /// What the device's calendars allow; nil in builds that show Google's calendar.
    private(set) var deviceAccess: DeviceCalendarAccess?
    var counts: [MailCounts] = []
    var error: String?
    @ObservationIgnored private var reportedSyncErrors = Set<String>()

    func reportSyncError(_ reason: String) {
        if reportedSyncErrors.insert(reason).inserted { error = reason }
    }

    /// How far ahead Calendar lists cached events.
    static let agendaDays: UInt32 = 14

    var unreadCount: Int { Int(today?.unreadCount ?? 0) }
    /// Inbox mail left in one account, or across all of them.
    func inboxLeft(account: String?) -> UInt64 {
        counts.filter { account == nil || $0.account == account }.reduce(0) { $0 + $1.inbox }
    }
    func later(account: String?) -> UInt64 {
        counts.filter { account == nil || $0.account == account }.reduce(0) { $0 + $1.later }
    }
    var defaultList: Int64? { lists.first(where: \.isDefault)?.id ?? lists.first?.id }
    /// Open tasks in one list, the count beside its heading.
    func openCount(list: Int64) -> Int { todos[list]?.filter { !$0.done }.count ?? 0 }
    /// The stored message a task came from; nil, with the reason shown, when it is gone.
    func mail(for todo: Todo) async -> Int64? {
        guard let core else { return nil }
        do {
            if let id = try await core.todoMail(id: todo.id) { return id }
            error = "The linked mail is no longer available."
        } catch { self.error = error.localizedDescription }
        return nil
    }
    /// Lists are loaded and none has an open task: To-do shows its clear-day sentence.
    var allClear: Bool { !lists.isEmpty && lists.allSatisfy { todos[$0.id]?.contains { !$0.done } == false } }

    func syncAfterSignIn(_ result: SignInResult?, mail: MailModel) async {
        guard let result, result.calendarGrant, let core = mail.core else {
            Task { await mail.sync() }
            return
        }
        self.core = core
        Task { await mail.sync(mailOnlyFor: result.account.id) }
        do { try await core.syncGoogle(accountId: result.account.id) }
        catch {
            let reason = "Google Calendar and Tasks for \(result.account.email): \(error.localizedDescription)"
            reportedSyncErrors.insert(reason)
            self.error = reason
        }
        await reload()
    }

    /// Pull to refresh on Calendar and To-do: syncs Google accounts before reloading the store.
    func refresh() async {
        if let core, !Storage.demo, device == nil {
            do {
                // One alert, set after the last account: text that changes under an open alert may not show.
                var failures: [String] = []
                for account in try await core.accounts() where account.kind == "Google account" || account.googleHostedPassword {
                    guard !Task.isCancelled else { return }
                    do { try await core.syncGoogle(accountId: account.id) }
                    catch { failures.append("Google Calendar and Tasks for \(account.email): \(error.localizedDescription)") }
                }
                reportedSyncErrors.formUnion(failures)
                if !failures.isEmpty { self.error = failures.joined(separator: "\n") }
            } catch { self.error = error.localizedDescription }
        }
        await reload()
    }

    func reload() async {
        await reloadMail()
        await reloadTodos()
        await reloadAgenda()
    }

    /// Today's summary and the mailbox counts; cheap, so mail changes call it.
    private var mailLoad = 0

    func reloadMail() async {
        guard let core else { return }
        // Task changes reload it too; only the latest request lands.
        mailLoad += 1
        let load = mailLoad
        do {
            var today = try await core.today(unreadLimit: 3)
            let counts = try await core.mailCounts()
            guard load == mailLoad else { return }
            today.events = withDevice(today.events, from: DateWords().day(today.day) ?? Date(), days: 1)
            self.today = today
            self.counts = counts
        } catch { if load == mailLoad { self.error = error.localizedDescription } }
    }

    private var todosLoad = 0

    func reloadTodos() async {
        guard let core else { return }
        // Adds, ticks and syncs reload at once; only the latest request lands, as on Android.
        todosLoad += 1
        let load = todosLoad
        do {
            let lists = try await core.todoLists()
            var todos: [Int64: [Todo]] = [:]
            for list in lists { todos[list.id] = try await core.todos(list: list.id, includeDone: true) }
            let tasksAccess = device == nil ? try await core.tasksAccessNeeded() : []
            guard load == todosLoad else { return }
            self.lists = lists
            self.todos = todos
            self.tasksAccess = tasksAccess
        } catch { if load == todosLoad { self.error = error.localizedDescription } }
        // Today's due tasks follow, as on Android.
        await reloadMail()
    }

    func reloadAgenda() async {
        guard let core else { return }
        do {
            let agenda = try await core.agenda(startDay: DateWords().coreDay(Date()), days: Self.agendaDays)
            let connected = try await core.calendarConnected()
            deviceAccess = device?.access
            // Allowed device calendars count as connected: an empty day is then a free one.
            calendarConnected = connected || deviceAccess == .granted
            calendarAccess = device == nil ? try await core.calendarAccessNeeded() : []
            calendarGranted = try await core.calendarGranted()
            // The demo's calendar only in the store that has one, not in `-LagomDemoCalendar`'s empty states.
            // Without Google sign-in a cached Google calendar cannot take a new event either.
            eventCalendars = Storage.demo ? (connected ? [EventCalendar(account: "", calendar: "demo", label: "Demo calendar")] : [])
                : device == nil ? try await core.eventCalendars() : []
            self.agenda = agenda
        } catch { self.error = error.localizedDescription }
        await reloadRange()
    }

    private var rangeLoad = 0

    func reloadRange() async {
        guard let core else { return }
        rangeLoad += 1
        let load = rangeLoad
        let (start, days) = (rangeStart, span.days)
        do {
            let items = try await core.agenda(startDay: DateWords().coreDay(start), days: UInt32(days))
            if load == rangeLoad { range = withDevice(items, from: start, days: days); loaded = (start, days) } // only the latest request lands
        } catch { if load == rangeLoad { self.error = error.localizedDescription } }
    }

    /// Core's events with the device's for the same days, once the device's calendars are allowed.
    private func withDevice(_ items: [AgendaItem], from start: Date, days: Int) -> [AgendaItem] {
        let from = Calendar.current.startOfDay(for: start)
        guard let device, device.access == .granted,
              let to = Calendar.current.date(byAdding: .day, value: days, to: from).map(Calendar.current.startOfDay(for:)) else { return items }
        return mergedAgenda(items, agendaItems(device.events(from: from, to: to), from: from, days: days))
    }

    /// "Show your calendar": the system asks once, then Calendar and Today fill.
    func allowDeviceCalendar() async {
        await device?.request()
        await reload()
    }

    /// Shows `day` in `span`; loads again only when the loaded days change.
    func show(_ span: CalendarSpan, at day: Date) async {
        let day = Calendar.current.startOfDay(for: day)
        let same = loaded.map { $0 == (span.start(day), span.days) } ?? false
        self.span = span
        anchor = day
        if same { return }
        range = []
        await reloadRange()
    }

    /// Previous or next day, week or month; 0 goes back to today.
    func move(_ delta: Int) async {
        await show(span, at: delta == 0 ? Date() : span.moved(anchor, by: delta))
    }

    /// Saves a new event; nil on success, else the core's words for the form. Google's copy is cached,
    /// so the week shows it at once.
    func createEvent(_ form: EventForm, in target: EventCalendar) async -> String? {
        guard let core else { return "No calendar is open" }
        do {
            if Storage.demo { try await core.addDemoEvent(form: form) }
            else { try await core.createEvent(accountId: target.account, calendar: target.calendar, form: form) }
        } catch {
            // A refused write scope hides New event and offers access again; the sheet keeps the draft.
            await reloadAgenda()
            return error.localizedDescription
        }
        await reloadAgenda()
        return nil
    }

    /// Desktop `new_event_default`: on today the next quarter hour (at most 23:45), on another day 09:00; an hour long.
    nonisolated static func newEventTimes(day: Date, now: Date = .now, calendar: Calendar = .current) -> (start: Date, end: Date) {
        let midnight = calendar.startOfDay(for: day)
        let minute: Int
        if calendar.isDate(day, inSameDayAs: now) {
            let c = calendar.dateComponents([.hour, .minute], from: now)
            minute = min(((c.hour ?? 0) * 60 + (c.minute ?? 0) + 14) / 15 * 15, 1425)
        } else { minute = 9 * 60 }
        // The wall clock, not minutes since midnight: on a clock-change day those are an hour off.
        let start = calendar.date(bySettingHour: minute / 60, minute: minute % 60, second: 0, of: midnight) ?? midnight
        return (start, start.addingTimeInterval(3600))
    }

    /// The form core reads: instants for a timed event, the first and last day for an all-day one.
    nonisolated static func eventForm(title: String, allDay: Bool, start: Date, end: Date, guests: String, description: String,
                                      meet: Bool, location: String = "", alert: EventAlert = .standard, calendar: Calendar = .current) -> EventForm {
        let words = DateWords(calendar: calendar)
        return EventForm(title: title, allDay: allDay, startUnix: Int64(start.timeIntervalSince1970.rounded(.down)),
                         endUnix: Int64(end.timeIntervalSince1970.rounded(.down)), firstDay: words.coreDay(start), lastDay: words.coreDay(end),
                         timeZone: calendar.timeZone.identifier, guests: guests, description: description, meet: meet,
                         location: location, reminders: alert.reminders)
    }

    nonisolated static func monday(_ date: Date, calendar: Calendar = .current) -> Date {
        let day = calendar.startOfDay(for: date)
        let sinceMonday = (calendar.component(.weekday, from: day) + 5) % 7
        // Again at midnight: where a day starts at 01:00 (a clock change at midnight), its week starts at 00:00.
        return calendar.startOfDay(for: calendar.date(byAdding: .day, value: -sinceMonday, to: day) ?? day)
    }

    /// Returns false, without asking core, for a blank title.
    @discardableResult
    func add(title: String, list: Int64, due: Date?) async -> Bool {
        let title = title.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let core, !title.isEmpty else { return false }
        do {
            _ = try await core.addTodo(list: list, title: title, dueDate: due.map { DateWords().coreDay($0) })
            await reloadTodos()
            return true
        } catch {
            // Named, since the field may already hold the next task.
            self.error = "Could not add “\(title)”: \(error.localizedDescription)"
            return false
        }
    }

    func edit(_ todo: Todo, title: String, due: Date?) async {
        let text = title.trimmingCharacters(in: .whitespacesAndNewlines)
        let rename = text.isEmpty || text == todo.title ? nil : text
        let words = DateWords()
        let changeDue = due != todo.due.flatMap(words.day)
        guard let core, rename != nil || changeDue else { return }
        do { try await core.editTodo(id: todo.id, title: rename, changeDue: changeDue, dueDate: due.map(words.coreDay)) }
        catch { self.error = error.localizedDescription }
        await reloadTodos()
    }

    /// Saves at once; `settle` keeps the lists as drawn a moment longer, so a tick is seen before its row moves.
    func toggle(_ todo: Todo, settle: Duration = .zero) async {
        guard let core else { return }
        do { try await core.setTodoDone(id: todo.id, done: !todo.done) } catch { self.error = error.localizedDescription }
        if settle > .zero { try? await Task.sleep(for: settle) }
        await reloadTodos()
    }

    func delete(_ todo: Todo) async {
        guard let core else { return }
        do { try await core.deleteTodo(id: todo.id) } catch { self.error = error.localizedDescription }
        await reloadTodos()
    }

    func addList(name: String) async {
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let core, !name.isEmpty else { return }
        do { _ = try await core.addTodoList(name: name) } catch { self.error = error.localizedDescription }
        await reloadTodos()
    }
}

/// Calendar's views, desktop `week::View`.
enum CalendarSpan: String, CaseIterable, Identifiable {
    case day = "Day", week = "Week", month = "Month"

    var id: Self { self }

    /// The first loaded day. Day loads its whole week, for the week strip above it; Month loads its 6 × 7 grid
    /// from the Monday on or before the 1st, as desktop `View::start`.
    func start(_ anchor: Date, calendar: Calendar = .current) -> Date {
        switch self {
        case .day, .week: PlannerModel.monday(anchor, calendar: calendar)
        case .month: PlannerModel.monday(calendar.dateInterval(of: .month, for: anchor)?.start ?? anchor, calendar: calendar)
        }
    }

    /// Days loaded from `start`: a week, or Month's six.
    var days: Int { self == .month ? 42 : 7 }

    /// Each loaded day at local midnight.
    func grid(_ anchor: Date, calendar: Calendar = .current) -> [Date] {
        let start = start(anchor, calendar: calendar)
        return (0..<days).compactMap { calendar.date(byAdding: .day, value: $0, to: start) }
    }

    /// Previous and next, desktop `move_week`: a day, a week, or a month, which lands on its 1st.
    func moved(_ anchor: Date, by delta: Int, calendar: Calendar = .current) -> Date {
        switch self {
        case .day: calendar.date(byAdding: .day, value: delta, to: anchor) ?? anchor
        case .week: calendar.date(byAdding: .day, value: 7 * delta, to: anchor) ?? anchor
        case .month: calendar.date(byAdding: .month, value: delta, to: calendar.dateInterval(of: .month, for: anchor)?.start ?? anchor) ?? anchor
        }
    }
}

/// New event's Alert, desktop `new_event::ALERTS`: Default keeps the calendar's alerts, None turns them off.
enum EventAlert: CaseIterable, Hashable {
    case standard, none, atStart, five, ten, thirty, hour, day

    var title: String {
        switch self {
        case .standard: "Default"
        case .none: "None"
        case .atStart: "At start"
        case .five: "5 min"
        case .ten: "10 min"
        case .thirty: "30 min"
        case .hour: "1 hour"
        case .day: "1 day"
        }
    }

    /// Minutes before the start, as `EventForm.reminders` takes them.
    var reminders: [UInt32]? {
        switch self {
        case .standard: nil
        case .none: []
        case .atStart: [0]
        case .five: [5]
        case .ten: [10]
        case .thirty: [30]
        case .hour: [60]
        case .day: [1440]
        }
    }
}
