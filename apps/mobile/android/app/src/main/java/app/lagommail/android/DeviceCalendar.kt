package app.lagommail.android

import android.Manifest
import android.content.ContentUris
import android.content.Context
import android.content.pm.PackageManager
import android.provider.CalendarContract.Instances
import app.lagommail.core.AgendaItem
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.ZoneOffset

/** How far the user lets lagom read the device's calendars. */
internal enum class DeviceCalendarAccess { NOT_ASKED, GRANTED, DENIED }

/** One event of the device's calendars, before it is listed under its days. Times are the provider's epoch milliseconds. */
internal data class DeviceEvent(val title: String, val calendar: String, val begin: Long, val end: Long, val allDay: Boolean = false,
    val location: String? = null)

/** The device's own calendars, read only: Google, Exchange and whatever else is added in the system's accounts, as iOS
 *  `DeviceCalendar`. Builds without Google sign-in show these in Calendar and Today. Nothing read here leaves the device. */
internal interface DeviceCalendar {
    fun granted(): Boolean
    /** Events that touch the instants from [from] until [to], in epoch milliseconds. */
    suspend fun events(from: Long, to: Long): List<DeviceEvent>
}

internal class SystemCalendar(private val context: Context) : DeviceCalendar {
    override fun granted() = context.checkSelfPermission(Manifest.permission.READ_CALENDAR) == PackageManager.PERMISSION_GRANTED

    override suspend fun events(from: Long, to: Long): List<DeviceEvent> = withContext(Dispatchers.IO) {
        // Instances has recurring events already expanded, one row per occurrence.
        val uri = Instances.CONTENT_URI.buildUpon().also { ContentUris.appendId(it, from); ContentUris.appendId(it, to) }.build()
        val columns = arrayOf(Instances.TITLE, Instances.CALENDAR_DISPLAY_NAME, Instances.BEGIN, Instances.END, Instances.ALL_DAY, Instances.EVENT_LOCATION)
        // Calendars hidden in the system's calendar app stay hidden here; a status is often not set at all.
        val shown = "${Instances.VISIBLE}=1 AND COALESCE(${Instances.STATUS},0)!=${Instances.STATUS_CANCELED}"
        context.contentResolver.query(uri, columns, shown, null, Instances.BEGIN)?.use { rows ->
            buildList {
                while (rows.moveToNext()) add(DeviceEvent(rows.getString(0).orEmpty(), rows.getString(1).orEmpty(), rows.getLong(2), rows.getLong(3),
                    rows.getInt(4) != 0, rows.getString(5)?.takeIf { it.isNotBlank() }))
            }
        }.orEmpty()
    }
}

/** Device events as core's rows: one under each local day the event touches, for [days] days from [start]. */
internal fun deviceItems(events: List<DeviceEvent>, start: LocalDate, days: Int, zone: ZoneId = ZoneId.systemDefault()): List<AgendaItem> =
    (0 until days).flatMap { offset ->
        val day = start.plusDays(offset.toLong())
        val from = day.atStartOfDay(zone).toInstant().toEpochMilli()
        val to = day.plusDays(1).atStartOfDay(zone).toInstant().toEpochMilli()
        events.mapNotNull { event ->
            if (event.allDay) {
                // The provider keeps an all-day event as UTC midnights in every zone: its dates, not its instants, are the days.
                val first = Instant.ofEpochMilli(event.begin).atZone(ZoneOffset.UTC).toLocalDate()
                val after = maxOf(Instant.ofEpochMilli(event.end).atZone(ZoneOffset.UTC).toLocalDate(), first.plusDays(1))
                if (day < first || day >= after) null
                else AgendaItem(day.toString(), "", event.calendar, event.title, first.atStartOfDay(zone).toEpochSecond(),
                    after.atStartOfDay(zone).toEpochSecond(), true, event.location, null)
            } else {
                // Core's overlap rule; an event without length counts on the day it starts.
                if (event.begin < to && (event.end > from || event.begin >= from)) AgendaItem(day.toString(), "", event.calendar, event.title,
                    Math.floorDiv(event.begin, 1000L), Math.floorDiv(event.end, 1000L), false, event.location, null)
                else null
            }
        }
    }

/** Core's cached events and the device's as one list in core's order: by day, all-day first, then by start.
 *  An account signed in here and added to the device has each event twice; the device's copy is left out. */
// shortcut: a copy is the same title at the same time (the same day for an all-day event), so a device event that
// only looks like a cached one is hidden too; compare provider event ids if that is reported.
internal fun mergedAgenda(core: List<AgendaItem>, device: List<AgendaItem>): List<AgendaItem> {
    fun key(item: AgendaItem) = Triple(item.day, item.title, if (item.allDay) null else item.startUnix to item.endUnix)
    val cached = core.mapTo(HashSet(), ::key)
    return (core + device.filter { key(it) !in cached }).sortedWith(compareBy({ it.day }, { !it.allDay }, { it.startUnix }))
}
