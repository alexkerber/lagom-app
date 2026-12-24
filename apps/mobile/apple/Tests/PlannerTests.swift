import XCTest

final class PresentationTests: XCTestCase {
    private func words(now: String) -> DateWords {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "UTC")!
        let base = DateWords(now: Date(), calendar: calendar, locale: Locale(identifier: "en_GB"))
        return DateWords(now: base.day(now)!.addingTimeInterval(10 * 3600), calendar: calendar, locale: base.locale)
    }
    private func at(_ words: DateWords, _ day: String, _ hour: Double = 9.7) -> Date { words.day(day)!.addingTimeInterval(hour * 3600) }

    func testAccountRowsSayNameThenKindAsOnTheMac() {
        XCTAssertEqual(accountKind(MailAccount(id: "a", email: "me@home.test", displayName: "Personal", kind: "Email and password")),
                       "Personal · Email and password")
        XCTAssertEqual(accountKind(MailAccount(id: "a", email: "me@home.test", displayName: "me@home.test", kind: "Google account")), "Google account")
        XCTAssertEqual(accountKind(MailAccount(id: "a", email: "me@home.test", displayName: "Personal")), "Personal")
    }

    func testListTimeFollowsTheDesktopDateColumn() {
        let w = words(now: "2026-11-10")
        XCTAssertEqual(w.listTime(at(w, "2026-11-10", 9.7)), "09:42")
        XCTAssertEqual(w.listTime(at(w, "2026-11-09")), "Yesterday")
        XCTAssertEqual(w.listTime(at(w, "2026-11-06")), "Fri")
        XCTAssertEqual(w.listTime(at(w, "2026-10-26")), "26 Oct")
        XCTAssertEqual(w.listTime(at(w, "2025-10-01")), "Oct 2025")
    }

    func testReadingDateFollowsTheDesktopReadingPane() {
        let w = words(now: "2026-11-10")
        XCTAssertEqual(w.readingDate(at(w, "2026-11-10")), "Today 09:42")
        XCTAssertEqual(w.readingDate(at(w, "2026-11-09")), "Yesterday 09:42")
        XCTAssertEqual(w.readingDate(at(w, "2026-11-06")), "Fri 09:42")
        XCTAssertEqual(w.readingDate(at(w, "2026-10-26")), "26 Oct, 09:42")
        XCTAssertEqual(w.readingDate(at(w, "2025-10-01")), "1 Oct 2025, 09:42")
        // A sender clock ahead of ours: a date, never "Today".
        XCTAssertEqual(w.readingDate(at(w, "2026-11-12")), "12 Nov, 09:42")
    }

    /// The asset catalog's icons are copies of the desktop's; a change there must reach iOS too.
    func testIconsAreTheDesktopIcons() throws {
        let apple = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
        let icons = apple.appendingPathComponent("Assets.xcassets/Icons")
        let desktop = apple.appendingPathComponent("../../desktop/assets/icons")
        let sets = try FileManager.default.contentsOfDirectory(atPath: icons.path).filter { $0.hasSuffix(".imageset") }
        XCTAssertFalse(sets.isEmpty)
        for set in sets {
            let name = String(set.dropLast(".imageset".count)) + ".svg"
            XCTAssertEqual(try Data(contentsOf: icons.appendingPathComponent(set).appendingPathComponent(name)),
                           try Data(contentsOf: desktop.appendingPathComponent(name)), name)
        }
    }

    func testMonthTitleShowsTheYearOnlyOutsideThisYear() {
        let w = words(now: "2026-11-20")
        XCTAssertEqual(w.monthTitle(at(w, "2026-11-02")).month, "November")
        XCTAssertNil(w.monthTitle(at(w, "2026-11-02")).year)
        XCTAssertEqual(w.monthTitle(at(w, "2027-01-04")).month, "January")
        XCTAssertEqual(w.monthTitle(at(w, "2027-01-04")).year, "2027")
        XCTAssertEqual(w.monthTitle(at(w, "2025-12-29")).year, "2025")
    }

    func testDateGroupsNameTheDayAsOnTheMac() {
        let w = words(now: "2026-11-12") // Thursday
        XCTAssertEqual(w.group(at(w, "2026-11-12")), "Today")
        XCTAssertEqual(w.group(at(w, "2026-11-11")), "Yesterday")
        XCTAssertEqual(w.group(at(w, "2026-11-10")), "Tuesday 10 November")
        XCTAssertEqual(w.group(at(w, "2026-11-02")), "Monday 2 November")
        XCTAssertEqual(w.group(at(w, "2025-12-31")), "Wednesday, 31 December 2025")
        let dates = [at(w, "2026-11-12"), at(w, "2026-11-10", 9), at(w, "2026-11-10", 15), at(w, "2025-12-31")]
        let groups = w.groups(dates) { $0 }
        XCTAssertEqual(groups.map(\.title), ["Today", "Tuesday 10 November", "Wednesday, 31 December 2025"])
        XCTAssertEqual(groups.map(\.items.count), [1, 2, 1])
    }

    func testDueChipsAreRelativeThenDatedAndOverdueBeforeToday() {
        let w = words(now: "2026-11-09")
        for (due, label, overdue) in [("2026-11-08", "Yesterday", true), ("2026-11-09T23:00:00Z", "Today", false),
                                      ("2026-11-10", "Tomorrow", false), ("2026-11-11", "Wednesday", false),
                                      ("2026-11-16", "16 Nov", false), ("2026-11-07", "7 Nov", true),
                                      ("2027-01-12", "12 Jan 2027", false), ("2025-11-12", "12 Nov 2025", true)] {
            XCTAssertEqual(w.due(due)?.label, label, due)
            XCTAssertEqual(w.due(due)?.overdue, overdue, due)
        }
        XCTAssertNil(w.due("soon"))
        XCTAssertEqual(w.dayTitle("2026-11-09"), "Today")
        XCTAssertEqual(w.dayTitle("2026-11-10"), "Tomorrow")
        XCTAssertEqual(w.dayTitle("2026-11-12"), "Thursday 12 November")
        XCTAssertEqual(w.coreDay(at(w, "2026-02-03")), "2026-02-03")
        var buddhist = Calendar(identifier: .buddhist)
        buddhist.timeZone = w.calendar.timeZone
        let thai = DateWords(now: w.now, calendar: buddhist, locale: w.locale)
        XCTAssertEqual(thai.coreDay(w.now), "2026-11-09", "core days stay Gregorian in other calendars")
        XCTAssertEqual(thai.due("2026-11-10")?.label, "Tomorrow")
    }

    func testGroupingKeepsOrderAndOnlyMergesNeighbours() {
        let groups = grouped(["a1", "a2", "b1", "a3"]) { String($0.prefix(1)) }
        XCTAssertEqual(groups.map(\.title), ["a", "b", "a"])
        XCTAssertEqual(groups.map(\.items), [["a1", "a2"], ["b1"], ["a3"]])
        // A title that comes back, as in search, still gets an id of its own for ForEach.
        XCTAssertEqual(groups.map(\.id), ["a", "b", "a #2"])
    }

    func testOnlyAFewArrivingOrLeavingRowsAnimate() {
        XCTAssertTrue(animatesRowChange(from: [1, 2, 3], to: [0, 1, 2, 3]), "new mail grows in")
        XCTAssertTrue(animatesRowChange(from: [1, 2, 3], to: [1, 3]), "a done row leaves")
        XCTAssertFalse(animatesRowChange(from: [1, 2, 3], to: [3, 2, 1]), "a reorder has nothing to show")
        XCTAssertFalse(animatesRowChange(from: [Int](), to: Array(0..<100)), "a page appears without motion")
        XCTAssertFalse(animatesRowChange(from: [1, 2], to: [1, 2]))
    }

    func testWeekBlocksShareOverlapsInLanesAsOnDesktop() {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "UTC")!
        let day = calendar.date(from: DateComponents(year: 2026, month: 11, day: 10))!
        let at = { (hour: Double) in Int64(day.timeIntervalSince1970 + hour * 3600) }
        func event(_ from: Double, _ to: Double, allDay: Bool = false) -> AgendaItem {
            AgendaItem(day: "2026-11-10", account: "a", calendar: "c", title: "", startUnix: at(from), endUnix: at(to), allDay: allDay, location: nil, joinUrl: nil)
        }
        let events = [event(9, 10), event(9.5, 11), event(10, 10.25), event(12, 12.1), event(-2, 1), event(23, 26), event(0, 24, allDay: true), event(23.98, 24)]
        let blocks = weekBlocks(events, day: day, calendar: calendar)
        XCTAssertEqual(blocks.map(\.index), [4, 0, 1, 2, 3, 5, 7], "all-day events stay off the grid")
        XCTAssertEqual(blocks.map(\.lane), [0, 0, 1, 0, 0, 0, 1], "the 10:00 event reuses the lane the 9:00 one left")
        XCTAssertEqual(blocks.map(\.lanes), [1, 2, 2, 2, 1, 2, 2])
        XCTAssertEqual(blocks[6].end - blocks[6].start, 36, "a 23:59 event moves up to stay 36 minutes tall")
        XCTAssertEqual(blocks[0].start, 0, "yesterday's overnight event starts at the top")
        XCTAssertEqual(blocks[4].end, 12 * 60 + 36, "a six-minute event draws 36 minutes tall")
        XCTAssertEqual(blocks[5].end, 1440, "an event past midnight ends at the bottom")
        XCTAssertEqual(PlannerModel.monday(day.addingTimeInterval(5 * 86400 + 3600), calendar: calendar),
                       calendar.date(from: DateComponents(year: 2026, month: 11, day: 9)), "Sunday belongs to the week before")
    }

    func testCalendarSpansLoadTheirDaysAndMoveAsOnDesktop() {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "Europe/Stockholm")!
        func day(_ year: Int, _ month: Int, _ day: Int) -> Date { calendar.date(from: DateComponents(year: year, month: month, day: day))! }
        let wednesday = day(2026, 12, 9)
        XCTAssertEqual(CalendarSpan.day.start(wednesday, calendar: calendar), day(2026, 12, 7), "Day loads its week, for the strip")
        XCTAssertEqual(CalendarSpan.week.grid(wednesday, calendar: calendar), (7...13).map { day(2026, 12, $0) })
        // December 2026 starts on a Tuesday: six weeks from Monday 30 November to Sunday 10 January.
        let month = CalendarSpan.month.grid(wednesday, calendar: calendar)
        XCTAssertEqual([month.count, month.count / 7], [42, 6])
        XCTAssertEqual(month.first, day(2026, 11, 30))
        XCTAssertEqual(month.last, day(2027, 1, 10))
        XCTAssertEqual(CalendarSpan.month.start(day(2026, 6, 20), calendar: calendar), day(2026, 6, 1), "a month that starts on a Monday starts the grid")
        // Summer time starts on 29 March 2026: every day is still a local midnight.
        XCTAssertEqual(CalendarSpan.week.grid(day(2026, 3, 25), calendar: calendar), (23...29).map { day(2026, 3, $0) })
        XCTAssertTrue(CalendarSpan.month.grid(day(2026, 3, 1), calendar: calendar).allSatisfy { calendar.component(.hour, from: $0) == 0 })

        // In Santiago, Sunday 6 September 2026 starts at 01:00; its week still starts at Monday's midnight.
        var santiago = Calendar(identifier: .gregorian)
        santiago.timeZone = TimeZone(identifier: "America/Santiago")!
        let saturday = santiago.date(from: DateComponents(year: 2026, month: 9, day: 5))!
        let sunday = santiago.startOfDay(for: santiago.date(byAdding: .day, value: 1, to: saturday)!)
        XCTAssertEqual(CalendarSpan.week.start(sunday, calendar: santiago), CalendarSpan.week.start(saturday, calendar: santiago))

        XCTAssertEqual(CalendarSpan.day.moved(wednesday, by: -1, calendar: calendar), day(2026, 12, 8))
        XCTAssertEqual(CalendarSpan.week.moved(wednesday, by: 1, calendar: calendar), day(2026, 12, 16))
        XCTAssertEqual(CalendarSpan.month.moved(day(2026, 1, 31), by: 1, calendar: calendar), day(2026, 2, 1), "the 1st, never 3 March")
        XCTAssertEqual(CalendarSpan.month.moved(day(2026, 1, 31), by: -1, calendar: calendar), day(2025, 12, 1))
    }

    func testMonthCellsShowThreeTitlesAndTheGridOpensNearTheFirstEvent() {
        func event(_ title: String) -> AgendaItem {
            AgendaItem(day: "2026-11-10", account: "a", calendar: "c", title: title, startUnix: 0, endUnix: 0, allDay: false, location: nil, joinUrl: nil)
        }
        let five = ["A", "B", "C", "D", "E"].map(event)
        XCTAssertEqual(monthLines(five).lines.map(\.title), ["A", "B", "C"])
        XCTAssertEqual(monthLines(five).more, 2)
        XCTAssertEqual(monthLines(Array(five.prefix(3))).more, 0, "three fit without a count")
        XCTAssertEqual(firstHour([WeekBlock(index: 0, start: 600, end: 660), WeekBlock(index: 1, start: 9 * 60 + 30, end: 600)]), 8)
        XCTAssertEqual(firstHour([WeekBlock(index: 0, start: 20, end: 60)]), 0)
        XCTAssertEqual(firstHour([WeekBlock]()), 8, "08:00 without a timed event")
    }

    func testSectionsKeepTheirStoredNames() {
        // `@AppStorage` restores these strings; renaming one would reset the user's last page.
        XCTAssertEqual(AppSection.allCases.map(\.rawValue), ["today", "mail", "calendar", "todo", "settings"])
        XCTAssertEqual(MailboxChoice.trash.mailbox, .trash)
    }

    func testTaskSwipeHasNoLaterAndDeletesOnlyAtMailsReach() {
        XCTAssertEqual(SwipeStage(dx: 120, width: 400, canDelete: true, canLater: false), .done)
        XCTAssertNil(SwipeStage(dx: -200, width: 400, canDelete: true, canLater: false))
        XCTAssertEqual(SwipeStage(dx: -240, width: 400, canDelete: true, canLater: false), .delete)
        XCTAssertEqual(SwipeStage(dx: -200, width: 400, canDelete: true), .later)
    }
}

@MainActor final class PlannerFixtureCore: LagomCore, @unchecked Sendable {
    var lists = [TodoList(id: 1, name: "Work", isDefault: false), TodoList(id: 2, name: "Private", isDefault: true)]
    var tasks: [Todo] = []
    var added: [(Int64, String, String?)] = []
    var counts = [MailCounts(account: "a", inbox: 3, later: 1), MailCounts(account: "b", inbox: 4, later: 0)]

    var accountList: [MailAccount] = []
    override func accounts() async throws -> [MailAccount] { accountList }
    var googleSyncs: [String] = []
    var onGoogleSync: ((String) -> Void)?
    var rejectGoogleSync = false
    override func syncGoogle(accountId: String) async throws {
        googleSyncs.append(accountId)
        if rejectGoogleSync { throw MailError.NotFound }
        onGoogleSync?(accountId)
    }
    override func todoLists() async throws -> [TodoList] { lists }
    /// Holds the next `todos` call after its snapshot until `release()`, once.
    var holdNextTodos = false
    private(set) var held: CheckedContinuation<Void, Never>?
    func release() { held?.resume(); held = nil }
    override func todos(list: Int64, includeDone: Bool) async throws -> [Todo] {
        let snapshot = tasks.filter { $0.list == list }
        if holdNextTodos { holdNextTodos = false; await withCheckedContinuation { held = $0 } }
        return snapshot
    }
    var refuseAdd = false
    override func addTodo(list: Int64, title: String, dueDate: String?) async throws -> Todo {
        if refuseAdd { throw MailError.Failed(reason: "not found") }
        added.append((list, title, dueDate))
        let todo = Todo(id: Int64(tasks.count + 1), list: list, title: title, due: dueDate, done: false, fromMail: false, mailSubject: nil)
        tasks.append(todo)
        return todo
    }
    override func editTodo(id: Int64, title: String?, changeDue: Bool, dueDate: String?) async throws {
        guard let index = tasks.firstIndex(where: { $0.id == id }) else { throw MailError.Failed(reason: "not found") }
        if let title { tasks[index].title = title }
        if changeDue { tasks[index].due = dueDate }
    }
    override func setTodoDone(id: Int64, done: Bool) async throws {
        guard let index = tasks.firstIndex(where: { $0.id == id }) else { throw MailError.Failed(reason: "not found") }
        tasks[index].done = done
    }
    override func today(unreadLimit: UInt32) async throws -> TodaySummary {
        TodaySummary(day: "2026-11-10", events: [], tasks: tasks.filter { !$0.done }, unreadCount: 3, unread: [])
    }
    override func mailCounts() async throws -> [MailCounts] { counts }
    var mail: [Int64: Int64] = [:]
    override func todoMail(id: Int64) async throws -> Int64? { mail[id] }
    /// Each agenda load as "first day, day count".
    var ranges: [String] = []
    var events: [AgendaItem] = []
    var refuseAgenda = false
    override func agenda(startDay: String, days: UInt32) async throws -> [AgendaItem] {
        ranges.append("\(startDay) \(days)")
        if refuseAgenda { throw MailError.Failed(reason: "database is locked") }
        return events
    }
    override func calendarConnected() async throws -> Bool { false }
    /// Google accounts that would be offered calendar and Tasks access.
    var googleAccess: [MailAccount] = []
    override func calendarAccessNeeded() async throws -> [MailAccount] { googleAccess }
    override func calendarGranted() async throws -> Bool { false }
    override func tasksAccessNeeded() async throws -> [MailAccount] { googleAccess }
    var calendars = [EventCalendar(account: "g", calendar: "primary", label: "Personal · you@gmail.com")]
    var created: [(String, String, EventForm)] = []
    var agendaLoads = 0
    override func eventCalendars() async throws -> [EventCalendar] { agendaLoads += 1; return calendars }
    override func createEvent(accountId: String, calendar: String, form: EventForm) async throws {
        if form.endUnix <= form.startUnix && !form.allDay { throw MailError.Failed(reason: "End must be later than start") }
        created.append((accountId, calendar, form))
    }
}

extension PresentationTests {
    func testNewEventDefaultsFollowTheMac() {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "Europe/Stockholm")!
        let day = calendar.date(from: DateComponents(year: 2026, month: 11, day: 20))!
        let at = { (h: Int, m: Int) in calendar.date(bySettingHour: h, minute: m, second: 0, of: day)! }
        XCTAssertEqual(PlannerModel.newEventTimes(day: day, now: at(13, 1), calendar: calendar).start, at(13, 15), "today: the next quarter hour")
        XCTAssertEqual(PlannerModel.newEventTimes(day: day, now: at(13, 0), calendar: calendar).start, at(13, 0))
        XCTAssertEqual(PlannerModel.newEventTimes(day: day, now: at(23, 50), calendar: calendar).start, at(23, 45), "never past 23:45")
        let other = PlannerModel.newEventTimes(day: day, now: at(13, 1).addingTimeInterval(86400), calendar: calendar)
        XCTAssertEqual(other.start, at(9, 0), "another day: 09:00")
        XCTAssertEqual(other.end, at(10, 0), "an hour long")
        // Clock-change days: 09:00 on the wall clock, not 540 minutes after midnight.
        for (month, day) in [(3, 29), (10, 25)] {
            let change = calendar.date(from: DateComponents(year: 2026, month: month, day: day))!
            let start = PlannerModel.newEventTimes(day: change, now: at(13, 1), calendar: calendar).start
            XCTAssertEqual(calendar.dateComponents([.hour, .minute], from: start), DateComponents(hour: 9, minute: 0), "2026-\(month)-\(day)")
        }
        let form = PlannerModel.eventForm(title: "Lunch", allDay: true, start: at(23, 30), end: at(23, 30).addingTimeInterval(3600),
                                          guests: "", description: "", meet: false, calendar: calendar)
        XCTAssertEqual([form.firstDay, form.lastDay], ["2026-11-20", "2026-11-21"], "all-day days are local dates")
        XCTAssertEqual(form.timeZone, "Europe/Stockholm")
        XCTAssertEqual(form.startUnix, Int64(at(23, 30).timeIntervalSince1970))
        XCTAssertNil(form.reminders, "Default keeps the calendar's alerts")
        // Alert as the Mac's choices send it: None is an empty list, the others one alert in minutes.
        XCTAssertEqual(EventAlert.allCases.map(\.title), ["Default", "None", "At start", "5 min", "10 min", "30 min", "1 hour", "1 day"])
        XCTAssertEqual(EventAlert.allCases.map(\.reminders), [nil, [], [0], [5], [10], [30], [60], [1440]])
        let placed = PlannerModel.eventForm(title: "Lunch", allDay: false, start: at(12, 0), end: at(13, 0), guests: "", description: "",
                                            meet: false, location: "Kitchen", alert: .ten, calendar: calendar)
        XCTAssertEqual(placed.location, "Kitchen")
        XCTAssertEqual(placed.reminders, [10])
    }

    @MainActor func testCalendarLoadsOnlyWhenItsDaysChange() async {
        let core = PlannerFixtureCore(noHandle: .init())
        let planner = PlannerModel()
        planner.core = core
        let words = DateWords()
        await planner.show(.week, at: words.day("2030-01-09")!)
        await planner.show(.day, at: words.day("2030-01-13")!) // the same week
        await planner.show(.month, at: words.day("2030-01-20")!)
        await planner.show(.month, at: words.day("2030-01-01")!) // the same month
        await planner.move(1)
        XCTAssertEqual(core.ranges, ["2030-01-07 7", "2029-12-31 42", "2030-01-28 42"])
        XCTAssertEqual(planner.anchor, words.day("2030-02-01"))

        core.refuseAgenda = true
        await planner.move(1)
        XCTAssertNotNil(planner.error)
        core.refuseAgenda = false
        await planner.show(.month, at: words.day("2030-03-15")!)
        XCTAssertEqual(core.ranges.suffix(2), ["2030-02-25 42", "2030-02-25 42"], "a failed load is tried again")
    }

    @MainActor func testPlannerSavesEventsThroughCoreAndReloadsTheWeek() async {
        let core = PlannerFixtureCore(noHandle: .init())
        let planner = PlannerModel()
        planner.core = core
        await planner.reloadAgenda()
        XCTAssertEqual(planner.eventCalendars.map(\.label), ["Personal · you@gmail.com"])
        let now = Date(timeIntervalSince1970: 1_800_000_000)
        let bad = PlannerModel.eventForm(title: "Lunch", allDay: false, start: now, end: now, guests: "", description: "", meet: false)
        let refused = await planner.createEvent(bad, in: planner.eventCalendars[0])
        XCTAssertEqual(refused, "End must be later than start", "core's words reach the form")
        XCTAssertEqual(core.agendaLoads, 2, "a refused event reloads the calendars: a refused write scope hides New event")
        let good = PlannerModel.eventForm(title: "Lunch", allDay: false, start: now, end: now.addingTimeInterval(3600), guests: "", description: "", meet: true)
        let saved = await planner.createEvent(good, in: planner.eventCalendars[0])
        XCTAssertNil(saved)
        XCTAssertEqual(core.created.map { "\($0.0) \($0.1) \($0.2.title) \($0.2.meet)" }, ["g primary Lunch true"])
        XCTAssertEqual(core.agendaLoads, 3, "the week reloads at once, with Google's copy")
        core.calendars = []
        await planner.reloadAgenda()
        XCTAssertTrue(planner.eventCalendars.isEmpty, "no writable calendar hides New event")
    }
}

extension PresentationTests {
    @MainActor func testEditingPreservesSyncedDueAndBlankTitleStillSavesDate() async throws {
        let core = PlannerFixtureCore(noHandle: .init())
        let planner = PlannerModel()
        planner.core = core
        let stamp = "2026-11-12T08:00:00Z"
        let task = Todo(id: 7, list: 1, title: "Milk", due: stamp, done: false, fromMail: false, mailSubject: nil)
        core.tasks = [task]
        await planner.edit(task, title: "  Bread  ", due: DateWords().day(stamp))
        let renamed = try XCTUnwrap(planner.todos[1]?.first)
        XCTAssertEqual(renamed.title, "Bread")
        XCTAssertEqual(renamed.due, stamp)
        await planner.edit(renamed, title: "  ", due: nil)
        XCTAssertEqual(planner.todos[1]?.first?.title, "Bread")
        XCTAssertNil(planner.todos[1]?.first?.due)
    }

    @MainActor func testPlannerAddsTrimmedTasksAndSkipsBlankOnes() async {
        let core = PlannerFixtureCore(noHandle: .init())
        let planner = PlannerModel()
        planner.core = core
        await planner.reload()
        XCTAssertEqual(planner.defaultList, 2)
        XCTAssertEqual(planner.unreadCount, 3)
        XCTAssertEqual(planner.inboxLeft(account: nil), 7)
        XCTAssertEqual(planner.inboxLeft(account: "b"), 4)
        XCTAssertEqual(planner.later(account: nil), 1)
        let blank = await planner.add(title: "  \n", list: 2, due: nil)
        XCTAssertFalse(blank)
        XCTAssertTrue(core.added.isEmpty, "a blank title never reaches core")
        var calendar = Calendar.current
        calendar.timeZone = .current
        let due = calendar.date(from: DateComponents(year: 2026, month: 11, day: 12, hour: 23, minute: 30))!
        let added = await planner.add(title: "  Pack  ", list: 1, due: due)
        XCTAssertTrue(added)
        XCTAssertEqual(core.added.first?.1, "Pack")
        XCTAssertEqual(core.added.first?.2, "2026-11-12", "a late evening stays on its local day")
        XCTAssertEqual(planner.todos[1]?.map(\.title), ["Pack"])
        XCTAssertEqual(planner.today?.tasks.count, 1)
        core.refuseAdd = true
        let refused = await planner.add(title: "Call Maja", list: 1, due: nil)
        XCTAssertFalse(refused)
        XCTAssertEqual(planner.error, "Could not add “Call Maja”: not found", "the alert names a refused task")
    }

    @MainActor func testAnOlderTaskReloadThatEndsLastNeverHidesANewTask() async {
        let core = PlannerFixtureCore(noHandle: .init())
        let planner = PlannerModel()
        planner.core = core
        core.holdNextTodos = true
        let old = Task { await planner.reloadTodos() }
        while core.held == nil { await Task.yield() }
        let added = await planner.add(title: "Second", list: 1, due: nil)
        XCTAssertTrue(added)
        XCTAssertEqual(planner.todos[1]?.map(\.title), ["Second"])
        core.release()
        await old.value
        XCTAssertEqual(planner.todos[1]?.map(\.title), ["Second"], "the older snapshot must not land")
    }

    @MainActor func testPlannerTogglesThroughCoreAndReloads() async {
        let core = PlannerFixtureCore(noHandle: .init())
        core.tasks = [Todo(id: 7, list: 1, title: "Call", due: nil, done: false, fromMail: false, mailSubject: nil)]
        let planner = PlannerModel()
        planner.core = core
        await planner.reloadTodos()
        XCTAssertEqual(planner.openCount(list: 1), 1)
        XCTAssertFalse(planner.allClear)
        await planner.toggle(planner.todos[1]![0])
        XCTAssertEqual(planner.todos[1]?.first?.done, true)
        XCTAssertEqual(planner.openCount(list: 1), 0, "a done task leaves the heading count")
        XCTAssertTrue(planner.allClear, "no open task in any list")
        XCTAssertEqual(planner.today?.tasks.count, 0)
        await planner.toggle(Todo(id: 99, list: 1, title: "Gone", due: nil, done: false, fromMail: false, mailSubject: nil))
        XCTAssertNotNil(planner.error, "a refused toggle is reported")
    }

    @MainActor func testTaskMailOpensItsMessageOrSaysItIsGone() async {
        let core = PlannerFixtureCore(noHandle: .init())
        core.mail = [7: 42]
        let planner = PlannerModel()
        planner.core = core
        let task = Todo(id: 7, list: 1, title: "Reply", due: nil, done: false, fromMail: true, mailSubject: "Hello")
        let found = await planner.mail(for: task)
        XCTAssertEqual(found, 42)
        XCTAssertNil(planner.error)
        core.mail = [:]
        let gone = await planner.mail(for: task)
        XCTAssertNil(gone)
        XCTAssertEqual(planner.error, "The linked mail is no longer available.")
    }
}

@MainActor final class FixtureCalendar: DeviceCalendar {
    var access = DeviceCalendarAccess.notAsked
    var answer = DeviceCalendarAccess.granted
    var stored: [DeviceEvent] = []
    private(set) var reads = 0
    func request() async { access = answer }
    func events(from: Date, to: Date) -> [DeviceEvent] { reads += 1; return stored.filter { $0.start < to && $0.end >= from } }
}

extension PresentationTests {
    func testDeviceEventsAreListedUnderEachLocalDayTheyTouch() {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "Europe/Stockholm")!
        let at = { (day: Int, hour: Int, minute: Int) in calendar.date(from: DateComponents(year: 2026, month: 11, day: day, hour: hour, minute: minute))! }
        let events = [
            DeviceEvent(title: "Lunch", calendar: "Work", start: at(10, 12, 0), end: at(10, 13, 0), location: "Kitchen"),
            // EventKit's all-day shape: local midnight to the last second of the last day.
            DeviceEvent(title: "Trip", calendar: "Home", start: at(10, 0, 0), end: at(11, 23, 59).addingTimeInterval(59), allDay: true),
            DeviceEvent(title: "Night train", calendar: "Home", start: at(10, 22, 0), end: at(11, 6, 0)),
            DeviceEvent(title: "Reminder", calendar: "Home", start: at(11, 0, 0), end: at(11, 0, 0)),
            DeviceEvent(title: "Last week", calendar: "Home", start: at(3, 9, 0), end: at(3, 10, 0)),
            DeviceEvent(title: "Ends at midnight", calendar: "Home", start: at(9, 22, 0), end: at(10, 0, 0)),
        ]
        let items = agendaItems(events, from: at(10, 15, 0), days: 2, calendar: calendar)
        XCTAssertEqual(items.map { "\($0.day) \($0.title)" }, ["2026-11-10 Lunch", "2026-11-10 Trip", "2026-11-10 Night train",
                                                              "2026-11-11 Trip", "2026-11-11 Night train", "2026-11-11 Reminder"])
        let lunch = items[0]
        XCTAssertEqual([lunch.startUnix, lunch.endUnix], [at(10, 12, 0), at(10, 13, 0)].map { Int64($0.timeIntervalSince1970) })
        XCTAssertEqual([lunch.account, lunch.calendar, lunch.location ?? ""], ["", "Work", "Kitchen"], "no mail account; the calendar's own name")
        XCTAssertTrue(items[1].allDay)
        XCTAssertNil(lunch.joinUrl)

        // Core's order: by day, all-day first, then by start. The device's copy of a cached event is left out.
        func cached(_ title: String, _ start: Date, allDay: Bool = false) -> AgendaItem {
            AgendaItem(day: "2026-11-10", account: "g", calendar: "Personal", title: title, startUnix: Int64(start.timeIntervalSince1970),
                       endUnix: Int64(start.timeIntervalSince1970) + 3600, allDay: allDay, location: nil, joinUrl: nil)
        }
        let core = [cached("Trip", at(10, 1, 0), allDay: true), cached("Standup", at(10, 9, 0)), cached("Lunch", at(10, 12, 0)),
                    cached("Night train", at(10, 22, 0))]
        XCTAssertEqual(mergedAgenda(core, items).map { "\($0.day) \($0.title) \($0.account)" },
                       ["2026-11-10 Trip g", "2026-11-10 Standup g", "2026-11-10 Lunch g", "2026-11-10 Night train g", "2026-11-10 Night train ",
                        "2026-11-11 Trip ", "2026-11-11 Night train ", "2026-11-11 Reminder "], "the same title and start with another end is another event")
        XCTAssertEqual(mergedAgenda(core, []).map(\.title), ["Trip", "Standup", "Lunch", "Night train"])

        // Santiago skips midnight on this Sunday: the day starts at 01:00 and still ends at Monday's midnight.
        calendar.timeZone = TimeZone(identifier: "America/Santiago")!
        let sunday = calendar.date(from: DateComponents(year: 2026, month: 9, day: 6, hour: 12))!
        let monday = calendar.date(from: DateComponents(year: 2026, month: 9, day: 7, hour: 0, minute: 30))!
        let early = [DeviceEvent(title: "Early", calendar: "Home", start: monday, end: monday.addingTimeInterval(1800))]
        XCTAssertTrue(agendaItems(early, from: sunday, days: 1, calendar: calendar).isEmpty)
        XCTAssertEqual(agendaItems(early, from: sunday, days: 2, calendar: calendar).map(\.day), ["2026-09-07"])
    }

    @MainActor func testWithoutGoogleSignInTheDeviceCalendarReplacesGooglesButtons() async {
        let core = PlannerFixtureCore(noHandle: .init())
        core.googleAccess = [MailAccount(id: "g", email: "you@gmail.com", displayName: "Personal", kind: "Google account")]
        let google = PlannerModel()
        google.core = core
        await google.reload()
        XCTAssertNil(google.deviceAccess)
        XCTAssertEqual([google.calendarAccess.count, google.tasksAccess.count], [1, 1], "with Google sign-in its buttons stay")

        let device = FixtureCalendar()
        // One event on the fixture core's day, one at noon today: in this week and on one day at any hour of the run.
        let fixtureDay = DateWords().day("2026-11-10")!
        let noon = Calendar.current.startOfDay(for: Date()).addingTimeInterval(12 * 3600)
        device.stored = [DeviceEvent(title: "Dentist", calendar: "Home", start: fixtureDay.addingTimeInterval(10 * 3600), end: fixtureDay.addingTimeInterval(11 * 3600)),
                         DeviceEvent(title: "Now", calendar: "Home", start: noon, end: noon.addingTimeInterval(60))]
        let planner = PlannerModel()
        planner.core = core
        planner.device = device
        await planner.reload()
        XCTAssertEqual(planner.deviceAccess, .notAsked)
        XCTAssertTrue(planner.calendarAccess.isEmpty && planner.tasksAccess.isEmpty, "no Google button can work without Google sign-in")
        XCTAssertFalse(planner.calendarConnected)
        XCTAssertTrue(planner.range.isEmpty && planner.today?.events.isEmpty == true)

        device.answer = .denied
        await planner.allowDeviceCalendar()
        XCTAssertEqual(planner.deviceAccess, .denied)
        XCTAssertTrue(planner.range.isEmpty && !planner.calendarConnected)
        XCTAssertEqual(device.reads, 0, "nothing is read before the user allows it")
        XCTAssertTrue(planner.eventCalendars.isEmpty, "a cached Google calendar takes no new event without Google sign-in")
        XCTAssertEqual(google.eventCalendars.count, 1)

        device.access = .granted // allowed in Settings
        await planner.reload()
        XCTAssertEqual(planner.deviceAccess, .granted)
        XCTAssertTrue(planner.calendarConnected, "an empty day now means a free one")
        XCTAssertEqual(planner.range.map(\.title), ["Now"])
        XCTAssertEqual(planner.today?.events.map(\.title), ["Dentist"])

        let allowed = PlannerModel()
        allowed.device = device
        XCTAssertTrue(allowed.calendarConnected, "already allowed: the week shows while the first load runs")
    }

    @MainActor func testPullToRefreshSyncsGoogleAccountsOnlyBeforeReloading() async {
        let core = PlannerFixtureCore(noHandle: .init())
        let granted = MailAccount(id: "g-granted", email: "granted@gmail.com", displayName: "Granted", kind: "Google account")
        let tasksOnly = MailAccount(id: "g-tasks-only", email: "tasksonly@gmail.com", displayName: "Tasks only", kind: "Google account")
        let imap = MailAccount(id: "imap", email: "imap@example.test", displayName: "IMAP", kind: "Email and password")
        core.accountList = [granted, tasksOnly, imap]
        core.googleAccess = [tasksOnly]
        let fetchedTask = Todo(id: 9, list: 2, title: "Synced task", due: nil, done: false, fromMail: false, mailSubject: nil)
        let fetchedEvent = AgendaItem(day: "2026-11-10", account: granted.id, calendar: "primary", title: "Synced event", startUnix: 10, endUnix: 20, allDay: false, location: nil, joinUrl: nil)
        core.onGoogleSync = { accountId in
            if accountId == granted.id { core.events = [fetchedEvent] }
            if accountId == tasksOnly.id { core.tasks = [fetchedTask] }
        }
        let planner = PlannerModel()
        planner.core = core
        await planner.refresh()
        XCTAssertEqual(core.googleSyncs, [granted.id, tasksOnly.id])
        XCTAssertEqual(planner.todos[2]?.map(\.title), ["Synced task"])
        XCTAssertEqual(planner.agenda.map(\.title), ["Synced event"])
        XCTAssertNil(planner.error)

        core.rejectGoogleSync = true
        let expectedError = [granted, tasksOnly].map { "Google Calendar and Tasks for \($0.email): It is no longer here." }.joined(separator: "\n")
        await planner.refresh()
        XCTAssertEqual(planner.error, expectedError)
        planner.error = nil
        await planner.refresh()
        XCTAssertEqual(planner.error, expectedError, "a failed user pull always shows its error")
    }
}
