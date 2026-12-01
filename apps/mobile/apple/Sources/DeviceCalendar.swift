import EventKit
import Foundation

/// How far the user lets lagom read the device's calendars.
enum DeviceCalendarAccess { case notAsked, granted, denied }

/// One event of the device's calendars, before it is listed under its days.
struct DeviceEvent {
    var title: String
    var calendar: String
    var start: Date
    var end: Date
    var allDay = false
    var location: String?
}

/// The device's own calendars, read only: iCloud, Google, Exchange and whatever else is added in Settings.
/// Builds without Google sign-in show these in Calendar and Today. Nothing read here leaves the device.
@MainActor protocol DeviceCalendar {
    var access: DeviceCalendarAccess { get }
    /// The system asks once; after an answer this returns at once.
    func request() async
    func events(from: Date, to: Date) -> [DeviceEvent]
}

final class SystemCalendar: DeviceCalendar {
    private let store = EKEventStore()

    var access: DeviceCalendarAccess {
        switch EKEventStore.authorizationStatus(for: .event) {
        case .fullAccess: .granted
        case .notDetermined: .notAsked
        // Write-only access cannot read events, so it counts as off.
        default: .denied
        }
    }

    func request() async { _ = try? await store.requestFullAccessToEvents() }

    func events(from: Date, to: Date) -> [DeviceEvent] {
        // shortcut: read on the main actor, a week of events is small; move it off when a large calendar stalls a reload.
        store.events(matching: store.predicateForEvents(withStart: from, end: to, calendars: nil))
            .filter { $0.status != .canceled }
            .map { DeviceEvent(title: $0.title ?? "", calendar: $0.calendar?.title ?? "", start: $0.startDate, end: $0.endDate,
                               allDay: $0.isAllDay, location: $0.location) }
    }
}

/// Device events as core's rows: one under each local day the event touches, for `days` days from `start`.
func agendaItems(_ events: [DeviceEvent], from start: Date, days: Int, calendar: Calendar = .current) -> [AgendaItem] {
    let words = DateWords(calendar: calendar)
    var items: [AgendaItem] = []
    var day = calendar.startOfDay(for: start)
    for _ in 0..<days {
        // The next day's own start: where a clock change skips midnight, a day later is not the start of a day.
        guard let next = calendar.date(byAdding: .day, value: 1, to: day).map(calendar.startOfDay(for:)) else { break }
        // Core's overlap rule; an event without length counts on the day it starts.
        for event in events where event.start < next && (event.end > day || event.start >= day) {
            items.append(AgendaItem(day: words.coreDay(day), account: "", calendar: event.calendar, title: event.title,
                                    startUnix: Int64(event.start.timeIntervalSince1970.rounded(.down)),
                                    endUnix: Int64(event.end.timeIntervalSince1970.rounded(.down)),
                                    allDay: event.allDay, location: event.location, joinUrl: nil))
        }
        day = next
    }
    return items
}

/// Core's cached events and the device's as one list in core's order: by day, all-day first, then by start.
/// An account signed in here and added to the device has each event twice; the device's copy is left out.
/// shortcut: a copy is the same title at the same time (the same day for an all-day event), so a device event that
/// only looks like a cached one is hidden too; compare provider event ids if that is reported.
func mergedAgenda(_ core: [AgendaItem], _ device: [AgendaItem]) -> [AgendaItem] {
    func key(_ item: AgendaItem) -> [String] { [item.day, item.title, item.allDay ? "all day" : "\(item.startUnix)-\(item.endUnix)"] }
    let cached = Set(core.map(key))
    return (core + device.filter { !cached.contains(key($0)) }).enumerated().sorted { a, b in
        (a.element.day, a.element.allDay ? 0 : 1, a.element.startUnix, a.offset) < (b.element.day, b.element.allDay ? 0 : 1, b.element.startUnix, b.offset)
    }.map(\.element)
}
