package app.lagommail.android

import app.lagommail.core.*
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.*
import org.junit.After
import org.junit.Assert.*
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File
import java.time.LocalDate
import java.time.ZoneOffset

@OptIn(ExperimentalCoroutinesApi::class)
class PlannerModelTest {
    @get:Rule val temporary = TemporaryFolder()
    private val dispatcher = StandardTestDispatcher()
    @Before fun setup() { Dispatchers.setMain(dispatcher) }
    @After fun teardown() { Dispatchers.resetMain() }
    private fun planner(core: FakeCore) = PlannerModel().apply { this.core = core }

    @Test fun addTrimsTitleSendsCoreDayAndRefusesBlankWithoutCore() = runTest(dispatcher) {
        val core = FakeCore(); val planner = planner(core); planner.reload()
        assertEquals(1L, planner.defaultList)
        assertFalse(planner.add("   ", 1, null))
        assertTrue(core.addedTodos.isEmpty())
        assertTrue(planner.add("  Pay rent ", 1, LocalDate.of(2026, 2, 3)))
        assertEquals(Triple(1L, "Pay rent", "2026-02-03"), core.addedTodos.single())
        assertEquals(listOf("Pay rent"), planner.todos[1]?.map { it.title })
        assertEquals("Today's tasks follow the change", listOf("Pay rent"), planner.today?.tasks?.map { it.title })
        assertTrue(planner.add("No date", 1, null))
        assertNull(core.addedTodos.last().third)
    }

    @Test fun editingPreservesSyncedDueAndBlankTitleStillSavesDate() = runTest(dispatcher) {
        val core = FakeCore()
        val planner = planner(core)
        val day = LocalDate.of(2026, 11, 12)
        val stamp = "2026-11-12T08:00:00Z"
        core.tasks += Todo(7, 1, "Milk", stamp, false, false, null)
        planner.edit(7, "Milk", day, "  Bread  ", day)
        val renamed = planner.todos.getValue(1).single()
        assertEquals("Bread", renamed.title)
        assertEquals(stamp, renamed.due)
        planner.edit(7, renamed.title, day, "  ", null)
        assertEquals(renamed.copy(due = null), planner.todos.getValue(1).single())
        planner.edit(7, renamed.title, null, "Oats", day.plusDays(1))
        assertEquals(renamed.copy(title = "Oats", due = "2026-11-13"), planner.todos.getValue(1).single())
    }

    @Test fun toggleAndDeleteReloadEveryListWithCompletedTasks() = runTest(dispatcher) {
        val core = FakeCore(); val planner = planner(core); planner.reload()
        planner.addList("Home")
        assertEquals(listOf("Tasks", "Home"), planner.lists.map { it.name })
        planner.add("Milk", 2, null); planner.add("Bread", 2, null)
        val milk = planner.todos.getValue(2).first { it.title == "Milk" }
        planner.toggle(milk)
        assertEquals("completed tasks stay in the list, after open ones", listOf("Bread" to false, "Milk" to true),
            planner.todos.getValue(2).map { it.title to it.done })
        assertEquals("the heading counts only open tasks", 1, planner.openCount(2))
        assertEquals(0, planner.openCount(1))
        planner.toggle(planner.todos.getValue(2).last())
        assertFalse(planner.todos.getValue(2).first { it.title == "Milk" }.done)
        planner.delete(planner.todos.getValue(2).first { it.title == "Bread" })
        assertEquals(listOf("Milk"), planner.todos.getValue(2).map { it.title })
        assertTrue(planner.todos.getValue(1).isEmpty())
    }

    @Test fun anOlderReloadThatEndsLastNeverUndoesAChange() = runTest(dispatcher) {
        val core = FakeCore(); val planner = planner(core)
        planner.add("Milk", 1, null)
        val gate = CompletableDeferred<Unit>(); core.todosGate = gate
        val old = async { planner.reloadTodos() }; runCurrent()
        planner.toggle(planner.todos.getValue(1).single())
        assertTrue(planner.todos.getValue(1).single().done)
        gate.complete(Unit); old.await()
        assertTrue("the older snapshot must not land", planner.todos.getValue(1).single().done)
    }

    @Test fun blankListNameAddsNothing() = runTest(dispatcher) {
        val core = FakeCore(); val planner = planner(core)
        planner.addList("  "); planner.reload()
        assertEquals(1, planner.lists.size)
    }

    @Test fun refusedCallShowsItsMessageAndKeepsThePage() = runTest(dispatcher) {
        val core = FakeCore(); val planner = planner(core)
        planner.add("Keep", 1, null)
        core.rejectPlanner = true
        assertFalse(planner.add("Refused", 1, null))
        assertEquals("the alert names a refused task", "Could not add “Refused”: Fixture task refused", planner.error)
        planner.error = null
        planner.toggle(planner.todos.getValue(1).single())
        assertEquals("Fixture task refused", planner.error)
        assertEquals(listOf("Keep" to false), planner.todos.getValue(1).map { it.title to it.done })
    }

    @Test fun defaultListFallsBackToTheFirst() = runTest(dispatcher) {
        val core = FakeCore().apply { todoLists[0] = todoLists[0].copy(isDefault = false); todoLists += TodoList(5, "Work", false) }
        val planner = planner(core); planner.reloadTodos()
        assertEquals(1L, planner.defaultList)
        core.todoLists[1] = core.todoLists[1].copy(isDefault = true); planner.reloadTodos()
        assertEquals(5L, planner.defaultList)
    }

    @Test fun agendaAsksForTwoWeeksFromTodayAndTodayCountsUnreadInbox() = runTest(dispatcher) {
        val event = AgendaItem("2026-11-14", "fixture", "Personal", "Plan", 10, 20, false, null, null)
        val google = MailAccount("google", "fixture@gmail.com", "Fixture")
        val core = FakeCore().apply { events = listOf(event); connected = true; calendarAccess = listOf(google); mail = listOf(row(1, unread = true), row(2), row(3, unread = true)) }
        val planner = planner(core); planner.reload()
        assertEquals("Calendar offers access for this account", listOf(google), planner.calendarAccess)
        assertEquals(LocalDate.now().toString() to 14u, core.agendaCalls.first())
        assertEquals("the tablet week loads with it", PlannerModel.monday(LocalDate.now()).toString() to 7u, core.agendaCalls[1])
        assertEquals(listOf(event), planner.agenda); assertTrue(planner.calendarConnected)
        assertEquals(2, planner.unreadCount)
        assertEquals(listOf(1L, 3L), planner.today?.unread?.map { it.id })
    }

    @Test fun weekStartsOnMondayAndMovesByWeeks() = runTest(dispatcher) {
        val core = FakeCore(); val planner = planner(core)
        assertEquals("Sunday belongs to the week before", LocalDate.of(2026, 11, 9), PlannerModel.monday(LocalDate.of(2026, 11, 15)))
        assertEquals(LocalDate.of(2026, 11, 9), PlannerModel.monday(LocalDate.of(2026, 11, 9)))
        val today = LocalDate.now()
        val thisWeek = PlannerModel.monday(today)
        planner.showCalendar(calendarStep(CalendarView.WEEK, planner.anchor, 1, today))
        assertEquals(thisWeek.plusWeeks(1), planner.rangeStart)
        assertEquals(thisWeek.plusWeeks(1).toString() to 7u, core.agendaCalls.last())
        planner.showCalendar(calendarStep(CalendarView.WEEK, planner.anchor, -2, today))
        planner.showCalendar(calendarStep(CalendarView.WEEK, planner.anchor, 0, today))
        assertEquals(thisWeek, planner.rangeStart)
        assertEquals(today, planner.anchor)
        assertNull("steps keep the device's own view", planner.view)
    }

    @Test fun dayStepsInsideTheWeekWithoutALoadAndMonthLoadsSixWeeks() = runTest(dispatcher) {
        val core = FakeCore(); val planner = planner(core)
        val sunday = LocalDate.of(2027, 1, 3)
        planner.showCalendar(LocalDate.of(2000, 1, 1)) // away from today's week, so the next call must load
        planner.showCalendar(sunday, CalendarView.DAY)
        assertEquals(LocalDate.of(2026, 12, 28).toString() to 7u, core.agendaCalls.last())
        val loads = core.agendaCalls.size
        planner.showCalendar(sunday.minusDays(3))
        assertEquals("the strip's own week is already loaded", loads, core.agendaCalls.size)
        planner.showCalendar(calendarStep(CalendarView.DAY, sunday, 1, sunday))
        assertEquals("Monday is the next week", LocalDate.of(2027, 1, 4).toString() to 7u, core.agendaCalls.last())
        planner.showCalendar(planner.anchor, CalendarView.MONTH)
        assertEquals(LocalDate.of(2026, 12, 28).toString() to 42u, core.agendaCalls.last())
        assertEquals(CalendarView.MONTH, planner.view)
        // Month's tap: the day opens on Day, in that day's week.
        planner.showCalendar(LocalDate.of(2027, 2, 7), CalendarView.DAY)
        assertEquals(LocalDate.of(2027, 2, 1).toString() to 7u, core.agendaCalls.last())
    }

    @Test fun anOlderRangesFailureDoesNotCoverTheRangeShown() = runTest(dispatcher) {
        val core = FakeCore(); val planner = planner(core)
        val gate = CompletableDeferred<Unit>(); core.agendaGate = gate; core.agendaFailure = "Month failed"
        val month = async { planner.showCalendar(LocalDate.of(2027, 1, 20), CalendarView.MONTH) }
        runCurrent()
        planner.showCalendar(LocalDate.of(2027, 1, 20), CalendarView.DAY)
        assertEquals(LocalDate.of(2027, 1, 18), planner.loadedStart)
        gate.complete(Unit); month.await()
        assertNull(planner.error)
        assertEquals(LocalDate.of(2027, 1, 18), planner.loadedStart)
    }

    @Test fun monthFromADayOnTheSameMondayIsNotLoadedUntilItsFetchEnds() = runTest(dispatcher) {
        val core = FakeCore(); val planner = planner(core)
        planner.showCalendar(LocalDate.of(2027, 2, 1), CalendarView.DAY)
        assertEquals(LocalDate.of(2027, 2, 1), planner.loadedStart)
        val gate = CompletableDeferred<Unit>(); core.agendaGate = gate
        val month = async { planner.showCalendar(LocalDate.of(2027, 2, 1), CalendarView.MONTH) }
        runCurrent()
        assertNull(planner.loadedStart)
        gate.complete(Unit); month.await()
        assertEquals(LocalDate.of(2027, 2, 1), planner.loadedStart)
    }

    @Test fun calendarLeftOnTodayFollowsTheNextDayButAPickedDayStays() = runTest(dispatcher) {
        val core = FakeCore(); val planner = planner(core)
        val today = planner.anchor
        planner.followToday(today.plusDays(1))
        assertEquals(today.plusDays(1), planner.anchor)
        planner.followToday(today.plusDays(2))
        assertEquals("still following", today.plusDays(2), planner.anchor)
        planner.showCalendar(LocalDate.of(2027, 3, 3))
        planner.followToday(today.plusDays(3))
        assertEquals(LocalDate.of(2027, 3, 3), planner.anchor)
    }

    @Test fun rangesAndStepsFollowDesktop() {
        val jan = LocalDate.of(2027, 1, 20)
        assertEquals("a week from its Monday", LocalDate.of(2027, 1, 18) to 7, calendarRange(CalendarView.WEEK, jan))
        assertEquals("Day loads its week for the strip", calendarRange(CalendarView.WEEK, jan), calendarRange(CalendarView.DAY, jan))
        assertEquals("no choice yet loads the week too", calendarRange(CalendarView.WEEK, jan), calendarRange(null, jan))
        assertEquals("1 January 2027 is a Friday", LocalDate.of(2026, 12, 28) to 42, calendarRange(CalendarView.MONTH, jan))
        assertEquals("a month on a Monday starts on it", LocalDate.of(2027, 2, 1) to 42, calendarRange(CalendarView.MONTH, LocalDate.of(2027, 2, 28)))
        // Six weeks hold every month, also a 31-day month that starts on a Sunday.
        for (month in 1..12) {
            val first = LocalDate.of(2026, month, 1)
            val (start, days) = calendarRange(CalendarView.MONTH, first)
            assertEquals(java.time.DayOfWeek.MONDAY, start.dayOfWeek)
            assertTrue(start <= first && start.plusDays(days - 1L) >= first.plusMonths(1).minusDays(1))
        }
        val today = LocalDate.of(2026, 12, 6)
        assertEquals(LocalDate.of(2027, 1, 21), calendarStep(CalendarView.DAY, jan, 1, today))
        assertEquals(LocalDate.of(2027, 1, 13), calendarStep(CalendarView.WEEK, jan, -1, today))
        assertEquals("a month lands on its 1st", LocalDate.of(2027, 2, 1), calendarStep(CalendarView.MONTH, LocalDate.of(2027, 1, 31), 1, today))
        assertEquals(LocalDate.of(2026, 12, 1), calendarStep(CalendarView.MONTH, jan, -1, today))
        CalendarView.entries.forEach { assertEquals(today, calendarStep(it, jan, 0, today)) }
    }

    @Test fun newWeekSelectsTodayWhenContainedOtherwiseItsFirstDay() {
        val start = LocalDate.of(2026, 11, 16)
        for (offset in 0L..6L) {
            val today = start.plusDays(offset)
            assertEquals(today, calendarDay(start, today))
        }
        assertEquals(start, calendarDay(start, start.minusDays(1)))
        assertEquals(start, calendarDay(start, start.plusDays(7)))
        val yearEnd = LocalDate.of(2026, 12, 28)
        assertEquals(LocalDate.of(2027, 1, 1), calendarDay(yearEnd, LocalDate.of(2027, 1, 1)))
    }

    @Test fun weekBlocksShareOverlapsInLanesAsOnDesktop() {
        val day = LocalDate.of(2026, 11, 10)
        val midnight = day.atStartOfDay(ZoneOffset.UTC).toEpochSecond()
        fun event(from: Double, to: Double, allDay: Boolean = false) =
            AgendaItem("2026-11-10", "a", "c", "", midnight + (from * 3600).toLong(), midnight + (to * 3600).toLong(), allDay, null, null)
        val events = listOf(event(9.0, 10.0), event(9.5, 11.0), event(10.0, 10.25), event(12.0, 12.1), event(-2.0, 1.0), event(23.0, 26.0),
            event(0.0, 24.0, allDay = true), event(23.98, 24.0))
        val blocks = weekBlocks(events, day, ZoneOffset.UTC)
        assertEquals("all-day events stay off the grid", listOf(4, 0, 1, 2, 3, 5, 7), blocks.map { it.index })
        assertEquals("the 10:00 event reuses the lane the 9:00 one left", listOf(0, 0, 1, 0, 0, 0, 1), blocks.map { it.lane })
        assertEquals(listOf(1, 2, 2, 2, 1, 2, 2), blocks.map { it.lanes })
        assertEquals("a 23:59 event moves up to stay 36 minutes tall", 36.0, blocks[6].end - blocks[6].start, 1e-9)
        assertEquals("yesterday's overnight event starts at the top", 0.0, blocks[0].start, 0.0)
        assertEquals("a six-minute event draws 36 minutes tall", 12 * 60 + 36.0, blocks[4].end, 1e-9)
        assertEquals("an event past midnight ends at the bottom", 1440.0, blocks[5].end, 0.0)
    }

    @Test fun withoutCoreNothingLoadsOrFails() = runTest(dispatcher) {
        val planner = PlannerModel()
        planner.reload()
        assertFalse(planner.add("Task", 1, null))
        assertNull(planner.today); assertNull(planner.error); assertEquals(0, planner.unreadCount)
    }

    @Test fun dueChipsAndDayTitlesUseRelativeWordsNearToday() {
        val words = DateWords(LocalDate.of(2026, 11, 14)) { date, skeleton -> "$skeleton $date" }
        assertEquals("Yesterday" to true, words.due("2026-11-13"))
        assertEquals("Today" to false, words.due("2026-11-14"))
        assertEquals("Tomorrow" to false, words.due("2026-11-15T09:00:00Z"))
        assertEquals("EEEE 2026-11-20" to false, words.due("2026-11-20"))
        assertEquals("dMMM 2026-11-21" to false, words.due("2026-11-21"))
        assertEquals("dMMM 2026-11-01" to true, words.due("2026-11-01"))
        assertEquals("dMMMyyyy 2027-01-02" to false, words.due("2027-01-02"))
        assertNull(words.due("soon")); assertNull(words.due("2026-02-30"))
        assertEquals("Today", words.dayTitle("2026-11-14"))
        assertEquals("Tomorrow", words.dayTitle("2026-11-15"))
        assertEquals("EEEEdMMMM 2026-11-13", words.dayTitle("2026-11-13"))
        assertEquals("not a day", words.dayTitle("not a day"))
    }

    @Test fun monthTitleShowsTheYearOnlyOutsideThisYear() {
        val words = DateWords(LocalDate.of(2026, 11, 20)) { date, skeleton -> "$skeleton $date" }
        assertEquals("MMMM 2026-11-02" to null, words.monthTitle(LocalDate.of(2026, 11, 2)))
        assertEquals("MMMM 2027-01-04" to "yyyy 2027-01-04", words.monthTitle(LocalDate.of(2027, 1, 4)))
        assertEquals("MMMM 2025-12-29" to "yyyy 2025-12-29", words.monthTitle(LocalDate.of(2025, 12, 29)))
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class OpenInboxTest {
    @get:Rule val temporary = TemporaryFolder()
    private val dispatcher = StandardTestDispatcher()
    @Before fun setup() { Dispatchers.setMain(dispatcher) }
    @After fun teardown() { Dispatchers.resetMain() }

    @Test fun todayMailOpensTheUnifiedInboxAndTheMessage() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(7, unread = true)) }
        val model = MailModel(open = { core }, attachmentDirectory = File(temporary.newFolder(), "attachments"))
        model.start()
        model.changeScope("fixture", Mailbox.SENT)
        model.changeSearch("old search")
        model.openInbox(7)
        assertNull(model.accountId); assertEquals(Mailbox.INBOX, model.mailbox); assertEquals("", model.searchText)
        assertEquals(7L, model.selectedId); assertEquals(7L, model.message?.row?.id)
        model.clearSelection()
        model.openInbox(null)
        assertNull(model.selectedId); assertEquals(listOf(7L), model.rows.map { it.id })
    }

    @Test fun newEventDefaultsAsTheMac() {
        val day = LocalDate.of(2026, 11, 20)
        val at = { h: Int, m: Int -> day.atTime(h, m) }
        assertEquals(at(10, 15) to at(11, 15), newEventTimes(day, at(10, 1)))
        assertEquals("a quarter hour stays", at(10, 15) to at(11, 15), newEventTimes(day, at(10, 15)))
        assertEquals("never past 23:45, and the hour runs into tomorrow", at(23, 45) to day.plusDays(1).atTime(0, 45), newEventTimes(day, at(23, 50)))
        assertEquals("another day opens at 09:00", day.plusDays(1).atTime(9, 0) to day.plusDays(1).atTime(10, 0), newEventTimes(day.plusDays(1), at(16, 0)))
        val stockholm = java.time.ZoneId.of("Europe/Stockholm")
        assertTrue(unambiguous(at(9, 0), stockholm))
        assertFalse("skipped in spring", unambiguous(LocalDate.of(2026, 3, 29).atTime(2, 30), stockholm))
        assertFalse("repeated in autumn", unambiguous(LocalDate.of(2026, 10, 25).atTime(2, 30), stockholm))
    }

    @Test fun eventFormSendsInstantsAndDaysAndCreateReportsCoreWords() = runTest(dispatcher) {
        val zone = java.time.ZoneId.of("Europe/Stockholm")
        val start = LocalDate.of(2026, 11, 20).atTime(9, 0)
        val form = eventForm("Lunch", start, start.plusDays(2), allDay = false, guests = "a@b.example", description = "", meet = true, zone = zone)
        assertEquals(start.atZone(zone).toEpochSecond(), form.startUnix)
        assertEquals(form.startUnix + 2 * 86_400, form.endUnix)
        assertEquals(Triple("2026-11-20", "2026-11-22", "Europe/Stockholm"), Triple(form.firstDay, form.lastDay, form.timeZone))

        val core = FakeCore().apply { connected = true; calendars = listOf(EventCalendar("acct", "primary", "Personal · you@gmail.com")) }
        val planner = PlannerModel().apply { this.core = core }; planner.reload()
        assertEquals(core.calendars, planner.eventCalendars)
        core.rejectEvent = "End must be later than start"
        assertEquals("End must be later than start", planner.createEvent(planner.eventCalendars[0], form))
        core.rejectEvent = null
        val loads = core.agendaCalls.size
        assertNull(planner.createEvent(planner.eventCalendars[0], form))
        assertEquals("acct" to "primary", core.createdEvents.single().let { it.first to it.second })
        assertTrue("the week reloads after saving", core.agendaCalls.size > loads)

        val demo = PlannerModel().apply { this.core = core; this.demo = true }; demo.reload()
        assertEquals(listOf("Demo calendar"), demo.eventCalendars.map { it.label })
        assertNull(demo.createEvent(demo.eventCalendars[0], form))
        assertEquals(1, core.demoEvents.size); assertEquals(1, core.createdEvents.size)
    }

    @Test fun eventFormCarriesLocationAndDesktopAlerts() {
        val start = LocalDate.of(2026, 11, 20).atTime(9, 0)
        fun form(location: String = "", alert: Int = 0) = eventForm("Lunch", start, start.plusHours(1), false, "", "", false, location = location, alert = alert)
        assertNull("a blank location sends none", form(location = "  ").location)
        assertEquals("Room 4", form(location = "Room 4").location)
        assertEquals(listOf("Default", "None", "At start", "5 min", "10 min", "30 min", "1 hour", "1 day"), EventAlerts.map { it.first })
        assertNull("Default keeps the calendar's own", form(alert = 0).reminders)
        assertEquals("None turns alerts off", emptyList<UInt>(), form(alert = 1).reminders)
        assertEquals(listOf(0u), form(alert = 2).reminders)
        assertEquals(listOf(1440u), form(alert = 7).reminders)
    }

    @Test fun guestLinesAndWeekLabelFollowDesktop() {
        fun guest(reply: String, organizer: Boolean = false) = EventGuest("a@b.example", null, reply, organizer)
        assertEquals("Accepted", guestLine(guest("accepted")))
        assertEquals("Maybe", guestLine(guest("tentative")))
        assertEquals("No reply", guestLine(guest("needsAction")))
        assertEquals("Organizer", guestLine(guest("", organizer = true)))
        assertEquals("Organizer · Declined", guestLine(guest("declined", organizer = true)))
        assertEquals("Week 49", weekLabel(LocalDate.of(2026, 12, 5)))
        // ISO weeks: 1 January 2027 is a Friday, still in 2026's week 53.
        assertEquals("Week 53", weekLabel(LocalDate.of(2027, 1, 1)))
    }

    @Test fun aSaveInFlightIsSentOnceAndItsAnswerWaitsForTheDialog() = runTest(dispatcher) {
        val core = FakeCore().apply { connected = true; calendars = listOf(EventCalendar("acct", "primary", "Personal · you@gmail.com")) }
        val planner = PlannerModel().apply { this.core = core }; planner.reload()
        val start = LocalDate.of(2026, 11, 20).atTime(9, 0)
        val form = eventForm("Lunch", start, start.plusHours(1), allDay = false, guests = "a@b.example", description = "", meet = false)
        val gate = CompletableDeferred<Unit>(); core.eventGate = gate
        planner.saveEvent(planner.eventCalendars[0], form); runCurrent()
        assertTrue(planner.savingEvent)
        // A dialog restored after rotation reads the model's flag; a second Save sends nothing.
        planner.saveEvent(planner.eventCalendars[0], form); runCurrent()
        gate.complete(Unit); advanceUntilIdle()
        assertEquals(1, core.createdEvents.size)
        assertFalse(planner.savingEvent)
        assertEquals("saved", "", planner.eventAnswer)
        core.eventGate = null; core.rejectEvent = "End must be later than start"
        planner.saveEvent(planner.eventCalendars[0], form); advanceUntilIdle()
        assertEquals("End must be later than start", planner.eventAnswer)
    }

    @Test fun toDoOffersTasksAccessForAccountsWithCalendarOnly() = runTest(dispatcher) {
        val account = MailAccount("g", "you@gmail.com", "Fixture")
        val core = FakeCore().apply { tasksAccess = listOf(account) }
        val planner = PlannerModel().apply { this.core = core }; planner.reloadTodos()
        assertEquals(listOf(account), planner.tasksAccess)
        core.tasksAccess = emptyList(); planner.reloadTodos()
        assertTrue(planner.tasksAccess.isEmpty())
    }

    private class FixtureCalendar(var allowed: Boolean = false, var stored: List<DeviceEvent> = emptyList()) : DeviceCalendar {
        var reads = 0
        override fun granted() = allowed
        override suspend fun events(from: Long, to: Long): List<DeviceEvent> { reads++; return stored.filter { it.begin < to && it.end >= from } }
    }

    @Test fun deviceEventsAreListedUnderEachLocalDayTheyTouch() {
        // West of UTC the provider's all-day UTC midnights fall on the evening before.
        val zone = java.time.ZoneId.of("America/Los_Angeles")
        fun at(day: Int, hour: Int) = LocalDate.of(2026, 11, day).atTime(hour, 0).atZone(zone).toInstant().toEpochMilli()
        fun utc(day: Int) = LocalDate.of(2026, 11, day).atStartOfDay(ZoneOffset.UTC).toInstant().toEpochMilli()
        val events = listOf(
            DeviceEvent("Lunch", "Work", at(10, 12), at(10, 13), location = "Kitchen"),
            DeviceEvent("Trip", "Home", utc(10), utc(12), allDay = true),
            DeviceEvent("Night train", "Home", at(10, 22), at(11, 6)),
            DeviceEvent("Reminder", "Home", at(11, 0), at(11, 0)),
            // Its instants start inside the last local day, its date is the day after.
            DeviceEvent("Day after", "Home", utc(12), utc(13), allDay = true),
            DeviceEvent("Ends at midnight", "Home", at(9, 22), at(10, 0)),
            DeviceEvent("Past midnight", "Home", at(11, 23), at(12, 0) + 500),
        )
        val items = deviceItems(events, LocalDate.of(2026, 11, 10), 2, zone)
        assertEquals(listOf("2026-11-10 Lunch", "2026-11-10 Trip", "2026-11-10 Night train", "2026-11-11 Trip", "2026-11-11 Night train", "2026-11-11 Reminder",
            "2026-11-11 Past midnight"), items.map { "${it.day} ${it.title}" })
        assertEquals("half a second into a day is on that day", listOf("Day after", "Past midnight"), deviceItems(events, LocalDate.of(2026, 11, 12), 1, zone).map { it.title })
        assertEquals("no mail account; the calendar's own name", AgendaItem("2026-11-10", "", "Work", "Lunch", at(10, 12) / 1000, at(10, 13) / 1000, false, "Kitchen", null), items[0])
        assertEquals("an all-day event spans its local days", Triple(true, at(10, 0) / 1000, at(12, 0) / 1000), items[1].let { Triple(it.allDay, it.startUnix, it.endUnix) })

        // Core's order: by day, all-day first, then by start. The device's copy of a cached event is left out.
        fun cached(title: String, start: Long, allDay: Boolean = false) = AgendaItem("2026-11-10", "g", "Personal", title, start / 1000, start / 1000 + 3600, allDay, null, null)
        val core = listOf(cached("Trip", at(10, 1), allDay = true), cached("Standup", at(10, 9)), cached("Lunch", at(10, 12)), cached("Night train", at(10, 22)))
        assertEquals("the same title and start with another end is another event",
            listOf("2026-11-10 Trip g", "2026-11-10 Standup g", "2026-11-10 Lunch g", "2026-11-10 Night train g", "2026-11-10 Night train ", "2026-11-11 Trip ",
                "2026-11-11 Night train ", "2026-11-11 Reminder ", "2026-11-11 Past midnight "),
            mergedAgenda(core, items).map { "${it.day} ${it.title} ${it.account}" })
        assertEquals(core, mergedAgenda(core, emptyList()))
    }

    @Test fun withoutGoogleSignInTheDeviceCalendarReplacesGooglesButtons() = runTest(dispatcher) {
        val google = MailAccount("g", "you@gmail.com", "Fixture")
        val core = FakeCore().apply { calendarAccess = listOf(google); tasksAccess = listOf(google); calendars = listOf(EventCalendar("g", "primary", "Personal")) }
        val withGoogle = PlannerModel().apply { this.core = core }; withGoogle.reload()
        assertNull(withGoogle.deviceAccess)
        assertEquals("with Google sign-in its buttons stay", listOf(google) to listOf(google), withGoogle.calendarAccess to withGoogle.tasksAccess)

        fun at(day: LocalDate, hour: Int) = day.atTime(hour, 0).atZone(java.time.ZoneId.systemDefault()).toInstant().toEpochMilli()
        // One event on the fake core's day, one in this week.
        val fixtureDay = LocalDate.of(2026, 11, 14)
        val device = FixtureCalendar(stored = listOf(DeviceEvent("Dentist", "Home", at(fixtureDay, 10), at(fixtureDay, 11)),
            DeviceEvent("Now", "Home", at(LocalDate.now(), 12), at(LocalDate.now(), 13))))
        val planner = PlannerModel().apply { this.core = core; this.device = device }; planner.reload()
        assertEquals(DeviceCalendarAccess.NOT_ASKED, planner.deviceAccess)
        assertTrue("no Google button can work without Google sign-in", planner.calendarAccess.isEmpty() && planner.tasksAccess.isEmpty())
        assertFalse(planner.calendarConnected)
        assertTrue(planner.week.isEmpty() && planner.today?.events?.isEmpty() == true)

        planner.deviceAnswered(false)
        assertEquals(DeviceCalendarAccess.DENIED, planner.deviceAccess)
        assertTrue(planner.week.isEmpty() && !planner.calendarConnected)
        assertEquals("nothing is read before the user allows it", 0, device.reads)
        assertTrue("a cached Google calendar takes no new event without Google sign-in", planner.eventCalendars.isEmpty())
        assertEquals(1, withGoogle.eventCalendars.size)

        device.allowed = true; planner.reload() // allowed in Settings
        assertEquals(DeviceCalendarAccess.GRANTED, planner.deviceAccess)
        assertTrue("an empty day now means a free one", planner.calendarConnected)
        assertEquals(listOf("Now"), planner.week.map { it.title })
        assertEquals(listOf("Dentist"), planner.today?.events?.map { it.title })
        assertTrue("already allowed: the week shows while the first load runs", PlannerModel().apply { this.device = device }.calendarConnected)
    }

    @Test fun pullToRefreshSyncsGoogleAccountsOnlyBeforeReloading() = runTest(dispatcher) {
        val granted = MailAccount("g-granted", "granted@gmail.com", "Granted", "Google account")
        val tasksOnly = MailAccount("g-tasks-only", "tasksonly@gmail.com", "Tasks only", "Google account")
        val imap = MailAccount("imap", "imap@example.test", "IMAP", "Email and password")
        val core = FakeCore().apply {
            otherAccounts = listOf(granted, tasksOnly, imap)
            calendarAccess = listOf(tasksOnly)
        }
        val fetchedEvent = AgendaItem("2026-11-14", granted.id, "primary", "Synced event", 10, 20, false, null, null)
        core.onGoogleSync = { accountId ->
            if (accountId == granted.id) core.events = listOf(fetchedEvent)
            if (accountId == tasksOnly.id) core.tasks += Todo(9, 1, "Synced task", null, false, false, null)
        }
        val planner = PlannerModel().apply { this.core = core }
        planner.refresh()
        assertEquals(listOf(granted.id, tasksOnly.id), core.googleSyncs)
        assertEquals(listOf("Synced task"), planner.todos[1]?.map { it.title })
        assertEquals(listOf("Synced event"), planner.agenda.map { it.title })
        assertNull(planner.error)

        core.onGoogleSync = { throw MailException.Failed("offline") }
        val expectedError = listOf(granted, tasksOnly).joinToString("\n") { "Google Calendar and Tasks for ${it.email}: offline" }
        planner.refresh()
        assertEquals(expectedError, planner.error)
        planner.error = null
        planner.refresh()
        assertEquals("a failed user pull always shows its error", expectedError, planner.error)
    }
}
