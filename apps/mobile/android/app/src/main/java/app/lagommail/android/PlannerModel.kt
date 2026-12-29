package app.lagommail.android

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import app.lagommail.core.*
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import java.time.Instant
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.ZoneId
import java.time.temporal.ChronoUnit
import java.util.Date
import java.util.Locale

/** The four top-level pages, as on desktop and iOS. The name is what the app restores at the next start. */
internal enum class AppSection(val title: String) { TODAY("Today"), MAIL("Mail"), CALENDAR("Calendar"), TODO("To-do") }

/** A localized date from an ICU skeleton such as "EEEEdMMMM", in the order and words of the device's language. */
internal fun localDate(date: LocalDate, skeleton: String): String =
    android.icu.text.DateFormat.getInstanceForSkeleton(skeleton, Locale.getDefault())
        .format(Date.from(date.atStartOfDay(ZoneId.systemDefault()).toInstant()))

/** Due chips and agenda titles, after iOS `DateWords` and the desktop's task chips. `format` takes an ICU skeleton. */
internal class DateWords(
    private val today: LocalDate = LocalDate.now(),
    private val format: (LocalDate, String) -> String = ::localDate,
) {
    /** A core day (`YYYY-MM-DD`, or the date part of an RFC 3339 instant). */
    fun day(value: String): LocalDate? {
        val parts = value.take(10).split("-").mapNotNull { it.toIntOrNull() }
        if (parts.size != 3) return null
        return runCatching { LocalDate.of(parts[0], parts[1], parts[2]) }.getOrNull()
    }

    /** A due chip: relative words near today, then a date; `overdue` before today. */
    fun due(value: String): Pair<String, Boolean>? {
        val date = day(value) ?: return null
        val offset = ChronoUnit.DAYS.between(today, date)
        val label = when (offset) {
            -1L -> "Yesterday"
            0L -> "Today"
            1L -> "Tomorrow"
            in 2L..6L -> format(date, "EEEE")
            else -> format(date, if (date.year == today.year) "dMMM" else "dMMMyyyy")
        }
        return label to (offset < 0)
    }

    /** An agenda section title. */
    fun dayTitle(value: String): String {
        val date = day(value) ?: return value
        return when (ChronoUnit.DAYS.between(today, date)) {
            0L -> "Today"
            1L -> "Tomorrow"
            else -> format(date, "EEEEdMMMM")
        }
    }

    /** The calendar header, desktop's month and quiet year: the year only outside this year, so a phone header stays one line. */
    fun monthTitle(date: LocalDate): Pair<String, String?> =
        format(date, "MMMM") to (if (date.year == today.year) null else format(date, "yyyy"))
}

/** Today, Todo and Calendar, as iOS `PlannerModel`. Core owns the task and event rules; this holds what the pages show. */
internal class PlannerModel : ViewModel() {
    var core: LagomCoreInterface? = null
    var today by mutableStateOf<TodaySummary?>(null); private set
    var lists by mutableStateOf<List<TodoList>>(emptyList()); private set
    /** Each list's tasks, open first, as core orders them. */
    var todos by mutableStateOf<Map<Long, List<Todo>>>(emptyMap()); private set
    var agenda by mutableStateOf<List<AgendaItem>>(emptyList()); private set
    var calendarConnected by mutableStateOf(false); private set
    /** Google accounts that still need calendar access: Calendar and Today offer it. */
    var calendarAccess by mutableStateOf<List<MailAccount>>(emptyList()); private set
    /** A Google account allows calendar access; until its first fetch Calendar waits for the sync. */
    var calendarGranted by mutableStateOf(false); private set
    /** Google accounts with Calendar but without Google Tasks: To-do offers Tasks again. */
    var tasksAccess by mutableStateOf<List<MailAccount>>(emptyList()); private set
    /** Calendar's day in focus, as desktop's `anchor`. */
    // shortcut: a time zone change keeps the old day until Today is tapped, as on iOS.
    var anchor by mutableStateOf(LocalDate.now()); private set
    /** The view chosen in Calendar's bar; null keeps the device's own (Day on phones, Week on tablets). */
    var view by mutableStateOf<CalendarView?>(null); private set
    /** The first day Calendar loads, and the events from it on: the anchor's week, or Month's six weeks. */
    var rangeStart by mutableStateOf(monday(LocalDate.now())); private set
    var week by mutableStateOf<List<AgendaItem>>(emptyList()); private set
    var error by mutableStateOf<String?>(null)
    private val reportedSyncErrors = mutableSetOf<String>()

    fun reportSyncError(reason: String) {
        if (reportedSyncErrors.add(reason)) error = reason
    }

    /** Calendars New event can write to; empty hides New event. A demo store gets the Mac's demo calendar. */
    var eventCalendars by mutableStateOf<List<EventCalendar>>(emptyList()); private set
    /** A demo store: New event goes into its fixture calendar, never to Google. */
    var demo = false
    /** The device's calendars, in builds without Google sign-in. With it, Google's sign-in buttons stay hidden. */
    var device: DeviceCalendar? = null
        set(value) {
            field = value
            deviceAccess = access()
            // Already allowed: Calendar opens on the week, not on an empty state, while the first load runs.
            if (deviceAccess == DeviceCalendarAccess.GRANTED) calendarConnected = true
        }
    /** What the device's calendars allow; null in builds that show Google's calendar. */
    var deviceAccess by mutableStateOf<DeviceCalendarAccess?>(null); private set
    // shortcut: a refusal is forgotten when the process ends; the next "Show your calendar" then gets the system's
    // silent no and shows Settings. Persist it if that extra tap is reported.
    private var deviceRefused = false

    private fun access(): DeviceCalendarAccess? = device?.let {
        if (it.granted()) DeviceCalendarAccess.GRANTED else if (deviceRefused) DeviceCalendarAccess.DENIED else DeviceCalendarAccess.NOT_ASKED
    }

    /** The system's answer to "Show your calendar": Calendar and Today fill, or Settings is offered. */
    suspend fun deviceAnswered(granted: Boolean) { deviceRefused = !granted; reload() }

    /** Core's events with the device's for the same days, once the device's calendars are allowed. */
    private suspend fun withDevice(items: List<AgendaItem>, start: LocalDate, days: Int): List<AgendaItem> {
        val device = device?.takeIf { it.granted() } ?: return items
        val zone = ZoneId.systemDefault()
        val events = device.events(start.atStartOfDay(zone).toInstant().toEpochMilli(), start.plusDays(days.toLong()).atStartOfDay(zone).toInstant().toEpochMilli())
        return mergedAgenda(items, deviceItems(events, start, days, zone))
    }

    val unreadCount: Int get() = today?.unreadCount?.toInt() ?: 0
    val defaultList: Long? get() = (lists.firstOrNull { it.isDefault } ?: lists.firstOrNull())?.id
    /** A list's tasks still to do, for its heading. */
    fun openCount(list: Long): Int = todos[list].orEmpty().count { !it.done }

    fun perform(action: suspend () -> Unit) = viewModelScope.launch {
        try { action() } catch (e: CancellationException) { throw e }
        catch (e: Exception) { error = e.mailMessage() }
    }

    suspend fun refreshGrant(core: LagomCoreInterface, account: MailAccount) {
        this.core = core
        try { core.syncGoogle(account.id) }
        catch (e: CancellationException) { throw e }
        catch (e: Exception) {
            val reason = "Google Calendar and Tasks for ${account.email}: ${e.mailMessage()}"
            reportedSyncErrors.add(reason)
            error = reason
        }
        reload()
    }

    /** Pull to refresh on Calendar and To-do: syncs Google accounts before reloading the store. */
    suspend fun refresh() {
        val core = core
        if (core != null && !demo && device == null) {
            try {
                // One alert, set after the last account, as on iOS.
                val failures = mutableListOf<String>()
                for (account in core.accounts()) {
                    if (account.kind != "Google account" && !account.googleHostedPassword) continue
                    try { core.syncGoogle(account.id) }
                    catch (e: CancellationException) { throw e }
                    catch (e: Exception) { failures += "Google Calendar and Tasks for ${account.email}: ${e.mailMessage()}" }
                }
                reportedSyncErrors.addAll(failures)
                if (failures.isNotEmpty()) error = failures.joinToString("\n")
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) { error = e.mailMessage() }
        }
        reload()
    }

    suspend fun reload() { reloadMail(); reloadTodos(); reloadAgenda() }

    // Loads overlap (start, pull, a change); only the newest request of each kind lands.
    private var todayRevision = 0
    private var todosRevision = 0
    private var agendaRevision = 0
    private var weekRevision = 0

    /** Today's summary; cheap, so mail changes call it. */
    suspend fun reloadMail() {
        val core = core ?: return
        val request = ++todayRevision
        guard {
            val summary = core.today(3u)
            val events = withDevice(summary.events, DateWords().day(summary.day) ?: LocalDate.now(), 1)
            if (request == todayRevision) today = summary.copy(events = events)
        }
    }

    suspend fun reloadTodos() {
        val core = core ?: return
        val request = ++todosRevision
        guard {
            val lists = core.todoLists()
            val todos = lists.associate { it.id to core.todos(it.id, true) }
            val access = if (device == null) core.tasksAccessNeeded() else emptyList()
            if (request != todosRevision) return@guard
            this.lists = lists
            this.todos = todos
            tasksAccess = access
        }
        reloadMail()
    }

    suspend fun reloadAgenda() {
        val core = core ?: return
        val request = ++agendaRevision
        guard {
            val agenda = core.agenda(LocalDate.now().toString(), AGENDA_DAYS)
            val connected = core.calendarConnected()
            val access = if (device == null) core.calendarAccessNeeded() else emptyList()
            val granted = core.calendarGranted()
            // The demo calendar only in the store that has one, not in the demo's empty states.
            // Without Google sign-in a cached Google calendar cannot take a new event either.
            val calendars = if (demo) (if (connected) listOf(EventCalendar("", "demo", "Demo calendar")) else emptyList())
                else if (device == null) core.eventCalendars() else emptyList()
            if (request != agendaRevision) return@guard
            eventCalendars = calendars
            deviceAccess = access()
            // Allowed device calendars count as connected: an empty day is then a free one.
            calendarConnected = connected || deviceAccess == DeviceCalendarAccess.GRANTED
            calendarAccess = access
            calendarGranted = granted
            this.agenda = agenda
        }
        // As iOS: the start's reload also fills the week, which may have asked before the store opened.
        reloadWeek()
    }

    suspend fun reloadWeek() {
        val core = core ?: return
        val request = ++weekRevision
        val (start, days) = calendarRange(view, anchor)
        // Only the newest request lands, its failure too: an older range's error must not cover the one shown.
        try {
            val items = withDevice(core.agenda(start.toString(), days.toUInt()), start, days)
            if (request == weekRevision) { week = items; loadedStart = start }
        } catch (e: CancellationException) { throw e } catch (e: Exception) { if (request == weekRevision) error = e.mailMessage() }
    }

    /** The first day of the range whose events have loaded; until it is [rangeStart] an empty day is not yet a free one. */
    var loadedStart by mutableStateOf<LocalDate?>(null); private set
    /** The day Calendar last took as today; while the anchor still is it, a new day moves Calendar on. */
    private var followed: LocalDate? = anchor

    /** Shows [day] in [view]. Loads only when the range changes, so a phone's week strip moves without a reload. */
    suspend fun showCalendar(day: LocalDate, view: CalendarView? = this.view) {
        val before = calendarRange(this.view, anchor)
        anchor = day
        followed = day.takeIf { it == LocalDate.now() }
        this.view = view
        val range = calendarRange(view, day)
        if (range == before) return
        rangeStart = range.first
        week = emptyList()
        // Day and Month can share a Monday: the old range's load must not mark the new one as loaded.
        loadedStart = null
        reloadWeek()
    }

    /** On entering Calendar: a page left on today moves to [today] after midnight; a day picked by hand stays. */
    suspend fun followToday(today: LocalDate = LocalDate.now()) {
        if (anchor == followed && anchor != today) { showCalendar(today); followed = today }
    }

    /** Desktop `save_new_event`: null once Google (or the demo store) has the event and the week shows it, else core's words. */
    suspend fun createEvent(calendar: EventCalendar, form: EventForm): String? {
        val core = core ?: return "lagom is not ready yet."
        try {
            if (demo) core.addDemoEvent(form) else core.createEvent(calendar.account, calendar.calendar, form)
        } catch (e: CancellationException) { throw e } catch (e: Exception) {
            // A refused write scope hides New event and offers access again; the dialog keeps the draft.
            reloadAgenda()
            return e.mailMessage()
        }
        reloadAgenda()
        return null
    }

    /** New event's save, owned here and not by the dialog: a dialog restored after rotation must neither send it
     *  again nor miss its answer. */
    var savingEvent by mutableStateOf(false); private set
    /** The save's answer for the dialog: "" once saved, else core's words; null while none waits. */
    var eventAnswer by mutableStateOf<String?>(null)

    fun saveEvent(calendar: EventCalendar, form: EventForm) {
        if (savingEvent) return
        savingEvent = true
        eventAnswer = null
        viewModelScope.launch { try { eventAnswer = createEvent(calendar, form) ?: "" } finally { savingEvent = false } }
    }

    /** The stored message a task came from; null, with the reason shown, when it is gone. */
    suspend fun mail(todo: Todo): Long? {
        val core = core ?: return null
        return try { core.todoMail(todo.id).also { if (it == null) error = "The linked mail is no longer available." } }
        catch (e: CancellationException) { throw e }
        catch (e: Exception) { error = e.mailMessage(); null }
    }

    /** Returns false, without asking core, for a blank title. */
    suspend fun add(title: String, list: Long, due: LocalDate?): Boolean {
        val core = core ?: return false
        val trimmed = title.trim()
        if (trimmed.isEmpty()) return false
        return try { core.addTodo(list, trimmed, due?.toString()); reloadTodos(); true }
        catch (e: CancellationException) { throw e }
        // Named, since the field may already hold the next task.
        catch (e: Exception) { error = "Could not add “$trimmed”: ${e.mailMessage()}"; false }
    }

    suspend fun edit(id: Long, originalTitle: String, originalDay: LocalDate?, title: String, due: LocalDate?) {
        val core = core ?: return
        val rename = title.trim().takeIf { it.isNotEmpty() && it != originalTitle }
        val changeDue = due != originalDay
        if (rename == null && !changeDue) return
        guard { core.editTodo(id, rename, changeDue, due?.toString()) }
        reloadTodos()
    }

    /** Saves at once; [settleMillis] keeps the lists as drawn a moment longer, so a tick is seen before its row moves. */
    suspend fun toggle(todo: Todo, settleMillis: Long = 0) {
        val core = core ?: return
        guard { core.setTodoDone(todo.id, !todo.done) }
        delay(settleMillis)
        reloadTodos()
    }

    suspend fun delete(todo: Todo) {
        val core = core ?: return
        guard { core.deleteTodo(todo.id) }
        reloadTodos()
    }

    suspend fun addList(name: String) {
        val core = core ?: return
        val trimmed = name.trim()
        if (trimmed.isEmpty()) return
        guard { core.addTodoList(trimmed) }
        reloadTodos()
    }

    /** As iOS: a failed call shows its message and leaves the page as it was. */
    private suspend fun guard(block: suspend () -> Unit): Boolean = try { block(); true }
        catch (e: CancellationException) { throw e }
        catch (e: Exception) { error = e.mailMessage(); false }

    companion object {
        /** How far ahead Calendar lists cached events. */
        const val AGENDA_DAYS = 14u
        /** The week's Monday; Sunday belongs to the week before. */
        fun monday(day: LocalDate): LocalDate = day.minusDays(day.dayOfWeek.value - 1L)
    }
}

/** Calendar's views, as desktop's `View`. */
internal enum class CalendarView(val title: String) { DAY("Day"), WEEK("Week"), MONTH("Month") }

/** Desktop `View::start` and `days`: Day and Week (or no choice yet) load the anchor's Monday-first week, so a phone's
 *  Day strip has its days; Month loads six weeks from the Monday on or before the 1st. */
internal fun calendarRange(view: CalendarView?, anchor: LocalDate): Pair<LocalDate, Int> =
    if (view == CalendarView.MONTH) PlannerModel.monday(anchor.withDayOfMonth(1)) to 42 else PlannerModel.monday(anchor) to 7

/** Desktop `move_week`: back or on by a day, a week or a month (a month lands on its 1st); 0 goes to today. */
internal fun calendarStep(view: CalendarView, anchor: LocalDate, delta: Long, today: LocalDate): LocalDate = when {
    delta == 0L -> today
    view == CalendarView.MONTH -> anchor.withDayOfMonth(1).plusMonths(delta)
    view == CalendarView.WEEK -> anchor.plusWeeks(delta)
    else -> anchor.plusDays(delta)
}

/** Desktop `week_label`: the day's ISO week, "Week 49". */
internal fun weekLabel(day: LocalDate) = "Week ${day.get(java.time.temporal.IsoFields.WEEK_OF_WEEK_BASED_YEAR)}"

/** A new week opens on today when it contains today, otherwise on its first day. */
internal fun calendarDay(weekStart: LocalDate, today: LocalDate): LocalDate =
    if (today >= weekStart && today < weekStart.plusDays(7)) today else weekStart

/** Desktop `new_event_default`: on today the next quarter hour (at most 23:45), on another day 09:00; an hour long. */
internal fun newEventTimes(day: LocalDate, now: LocalDateTime): Pair<LocalDateTime, LocalDateTime> {
    val minute = if (day == now.toLocalDate()) minOf((now.hour * 60 + now.minute + 14) / 15 * 15, 1425) else 9 * 60
    val start = day.atStartOfDay().plusMinutes(minute.toLong())
    return start to start.plusMinutes(60)
}

/** The core's form from the pickers: instants for a timed event, the first and last day for an all-day one. */
internal fun eventForm(title: String, start: LocalDateTime, end: LocalDateTime, allDay: Boolean, guests: String, description: String,
    meet: Boolean, zone: ZoneId = ZoneId.systemDefault(), location: String = "", alert: Int = 0): EventForm =
    EventForm(title, allDay, start.atZone(zone).toEpochSecond(), end.atZone(zone).toEpochSecond(), start.toLocalDate().toString(),
        end.toLocalDate().toString(), zone.id, guests, description, meet, location.ifBlank { null }, EventAlerts[alert].second)

/** Desktop `ALERTS`: each choice and its minutes before the start. Default keeps the calendar's own, None turns alerts off. */
internal val EventAlerts: List<Pair<String, List<UInt>?>> = listOf("Default" to null, "None" to emptyList(), "At start" to listOf(0u),
    "5 min" to listOf(5u), "10 min" to listOf(10u), "30 min" to listOf(30u), "1 hour" to listOf(60u), "1 day" to listOf(1440u))

/** Desktop `guest_line`: "Organizer · Accepted", the reply as Google reports it, in words. */
internal fun guestLine(guest: EventGuest): String {
    if (guest.organizer && guest.reply.isEmpty()) return "Organizer"
    val reply = when (guest.reply) { "accepted" -> "Accepted"; "declined" -> "Declined"; "tentative" -> "Maybe"; else -> "No reply" }
    return if (guest.organizer) "Organizer · $reply" else reply
}

/** Desktop `interval`: a wall-clock time that daylight saving skips or repeats has no single instant. */
internal fun unambiguous(at: LocalDateTime, zone: ZoneId = ZoneId.systemDefault()) = zone.rules.getValidOffsets(at).size == 1

/** A timed event placed on the week grid, desktop `week::layout`: minutes from midnight, and its lane among overlaps. */
internal data class WeekBlock(val index: Int, val start: Double, val end: Double, val lane: Int = 0, val lanes: Int = 1)

/** iOS `weekBlocks`: timed events on `day` as blocks at least 36 minutes tall; overlapping events share the width in lanes. */
internal fun weekBlocks(events: List<AgendaItem>, day: LocalDate, zone: ZoneId = ZoneId.systemDefault()): List<WeekBlock> {
    val from = day.atStartOfDay(zone).toEpochSecond()
    val to = day.plusDays(1).atStartOfDay(zone).toEpochSecond()
    fun minute(unix: Long): Double = Instant.ofEpochSecond(unix).atZone(zone).toLocalTime().let { it.hour * 60 + it.minute + it.second / 60.0 }
    // shortcut: a repeated DST hour shares one wall-clock row, as on desktop.
    val blocks = events.withIndex().filter { (_, e) -> !e.allDay && e.startUnix < to && e.endUnix > from }.map { (i, e) ->
        val top = if (e.startUnix <= from) 0.0 else minute(e.startUnix)
        val bottom = if (e.endUnix >= to) 1440.0 else minute(e.endUnix)
        // A late event keeps its 36 minutes by starting earlier, so it never draws flat at the bottom.
        val start = minOf(top, 1440.0 - 36)
        WeekBlock(i, start, minOf(maxOf(bottom, start + 36), 1440.0))
    }.sortedWith(compareBy({ it.start }, { it.end }, { it.index })).toMutableList()
    var group = 0
    var until = 0.0
    val lanes = mutableListOf<Double>()
    for (i in blocks.indices) {
        if (blocks[i].start >= until) {
            for (j in group until i) blocks[j] = blocks[j].copy(lanes = lanes.size)
            group = i
            lanes.clear()
        }
        val free = lanes.indexOfFirst { it <= blocks[i].start }
        val lane = if (free < 0) lanes.size else free
        if (lane == lanes.size) lanes += blocks[i].end else lanes[lane] = blocks[i].end
        blocks[i] = blocks[i].copy(lane = lane)
        until = if (group == i) blocks[i].end else maxOf(until, blocks[i].end)
    }
    for (j in group until blocks.size) blocks[j] = blocks[j].copy(lanes = lanes.size)
    return blocks
}
