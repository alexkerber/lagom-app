import SwiftUI

/// The desktop's calm Today page: schedule, what is due, and a short look at unread mail.
struct TodayView: View {
    let planner: PlannerModel
    let model: MailModel
    let openMail: (Int64?) -> Void
    /// A phone's way to Settings beside the title; the iPad has its sidebar row.
    var openSettings: (() -> Void)? = nil
    @Environment(\.horizontalSizeClass) private var width
    /// Dynamic Type scale of the display size, so tracking stays the same share of an em.
    @ScaledMetric(relativeTo: .largeTitle) private var typeScale: CGFloat = 1
    @State private var newTask = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 32) {
                sentence
                if width == .regular {
                    HStack(alignment: .top, spacing: 32) { schedule; tasks }
                } else {
                    schedule
                    tasks
                }
                mail
            }
            .pageEdges().padding(.bottom, 16)
        }
        .refreshable { await planner.reload() }
        .background(Theme.background)
        .sheet(isPresented: $newTask) { NewTaskView(planner: planner, list: planner.defaultList, due: Date()).duoRail() }
    }

    /// The desktop's Today top (`home::today_top`): the day, a greeting, when to look at mail next and the way into
    /// the Inbox. The unread count is ink and opens the Inbox; the rest of the line is ink2.
    private var sentence: some View {
        let now = Date.now
        let greeting = switch Calendar.current.component(.hour, from: now) {
        case 0..<12: "Good morning."
        case 12..<18: "Good afternoon."
        default: "Good evening."
        }
        let next = nextMailCheck(nowUnix: Int64(now.timeIntervalSince1970), events: planner.today?.events ?? [])
            .map { "Check your mail at \(Date(timeIntervalSince1970: TimeInterval($0)).formatted(.dateTime.hour().minute()))." }
            ?? "That's it for today."
        var line = AttributedString(planner.unreadCount == 0 ? "Nothing unread" : "\(planner.unreadCount) unread")
        line.link = URL(string: "lagom-today:mail")
        line.foregroundColor = Theme.ink
        var rest = AttributedString(". ")
        rest.foregroundColor = Theme.ink
        var check = AttributedString(next)
        check.foregroundColor = Theme.secondary
        line += rest + check
        let hero: CGFloat = width == .regular ? 48 : 34
        let size: CGFloat = width == .regular ? 28 : 22
        return VStack(alignment: .leading, spacing: 12) {
            // The app bar every page shares, then the day.
            PageTitle(title: "Today") {
                if let openSettings { BarButton(title: "Settings", icon: "settings", action: openSettings) }
                BarButton(title: "New task", icon: "plus") { newTask = true }.disabled(planner.lists.isEmpty).keyboardShortcut("t", modifiers: [])
            }
            MonoLabel(text: now.formatted(.dateTime.weekday(.wide).day().month(.wide)))
            Text(greeting)
                .font(.custom(Theme.Face.display, size: hero, relativeTo: .largeTitle))
                .tracking(hero * typeScale * Theme.Face.displayTracking)
                .foregroundStyle(Theme.ink).accessibilityAddTraits(.isHeader)
            Text(line)
                .font(.custom(Theme.Face.display, size: size, relativeTo: .title))
                .tracking(size * typeScale * Theme.Face.displayTracking)
                .tint(Theme.ink)
                .environment(\.openURL, OpenURLAction { url in
                    guard url.absoluteString == "lagom-today:mail" else { return .systemAction }
                    openInbox()
                    return .handled
                })
            // The page's only call to action, as on the Mac.
            HouseButton(title: "Open Inbox", icon: "inbox", primary: true, action: openInbox).padding(.top, 4)
        }
    }

    /// The unified Inbox's list, not a message left open there earlier.
    private func openInbox() {
        model.selectedID = nil
        openMail(nil)
    }

    private var schedule: some View {
        let events = planner.today?.events ?? []
        let now = Date()
        // The now line sits before the first timed event still to start, as on desktop.
        let nowIndex = events.firstIndex { !$0.allDay && Date(timeIntervalSince1970: TimeInterval($0.startUnix)) > now } ?? events.count
        return VStack(alignment: .leading, spacing: 4) {
            MonoLabel(text: "Schedule").padding(.bottom, 8)
            if events.isEmpty {
                quiet(planner.calendarConnected ? "Nothing scheduled today."
                      : planner.deviceAccess == .notAsked ? "Your calendar is not shown yet."
                      : planner.deviceAccess == .denied ? "Calendar access is off."
                      : !planner.calendarAccess.isEmpty ? "Google Calendar is not connected."
                      : planner.calendarGranted ? "Your calendar shows here after the next sync."
                      : "Add a Google account to see your calendar here.", icon: "calendar")
            } else {
                ForEach(Array(events.enumerated()), id: \.offset) { index, event in
                    if index == nowIndex { NowLine(now: now) }
                    EventRow(event: event, accent: accountAccent(model.accounts, event.account), now: now)
                }
                if nowIndex == events.count { NowLine(now: now) }
            }
            // Also beside another account's calendar: each Google account allows its own.
            if !planner.calendarAccess.isEmpty {
                CalendarAccessButtons(planner: planner, model: model, accounts: planner.calendarAccess).padding(.top, 4)
            }
            DeviceCalendarButton(planner: planner).padding(.top, 4)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var tasks: some View {
        VStack(alignment: .leading, spacing: 0) {
            MonoLabel(text: "To-do").padding(.bottom, 8)
            let tasks = planner.today?.tasks ?? []
            if tasks.isEmpty { quiet("Nothing due today.", icon: "todo").padding(.bottom, 6) }
            ForEach(tasks, id: \.id) { todo in
                TodoRow(todo: todo, toggle: { await planner.toggle(todo, settle: tickSettle) },
                        openMail: { Task { if let id = await planner.mail(for: todo) { openMail(id) } } })
            }
            AddRow(title: "New task") { newTask = true }.disabled(planner.lists.isEmpty)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var mail: some View {
        VStack(alignment: .leading, spacing: 4) {
            MonoLabel(text: "Mail").padding(.bottom, 8)
            let unread = planner.today?.unread ?? []
            if unread.isEmpty {
                quiet(model.accounts.isEmpty ? "Add an account in Mail to see new mail here." : "No unread mail in Inbox.", icon: "inbox")
            }
            ForEach(unread, id: \.id) { row in
                Button { openMail(row.id) } label: {
                    HStack(spacing: 10) {
                        Circle().fill(Theme.accent).frame(width: 7, height: 7)
                        Text(RowPresentation(row).sender).lagomFont(.base, .semibold).lineLimit(1)
                        Text(RowPresentation(row).subject).lagomFont(.base).foregroundStyle(Theme.secondary).lineLimit(1)
                        Spacer(minLength: 0)
                    }
                    .frame(minHeight: 44).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityHint("Opens the message")
            }
        }
    }
}

/// Small Geist Mono capitals, the site's labels: Today's date and section titles.
struct MonoLabel: View {
    let text: String
    var body: some View {
        Text(text.uppercased()).font(.custom(Theme.Face.label, size: 13, relativeTo: .footnote))
            .foregroundStyle(Theme.secondary).accessibilityLabel(text).accessibilityAddTraits(.isHeader)
    }
}

private func quiet(_ text: String, icon: String) -> some View {
    HStack(alignment: .firstTextBaseline, spacing: 8) {
        Icon(icon).alignmentGuide(.firstTextBaseline) { $0[.bottom] - 3 }
        Text(text).lagomFont(.snippet)
    }
    .foregroundStyle(Theme.secondary)
}

/// One grant per Google account that needs it. With more than one, each names its address: Google must be
/// answered with that account, so the first must not stand for all of them.
struct CalendarAccessButtons: View {
    let planner: PlannerModel
    let model: MailModel
    let accounts: [MailAccount]
    /// To-do's grant for Google Tasks; Calendar's grant asks for both.
    var tasks = false

    var body: some View {
        if !accounts.isEmpty {
            VStack(alignment: .leading, spacing: 8) {
                ForEach(accounts, id: \.id) { account in
                    CalendarAccessButton(planner: planner, model: model, account: account,
                                         title: account.googleHostedPassword ? "Sign in with Google · \(account.email)" : accounts.count == 1 ? (tasks ? "Allow Google Tasks access" : "Show your Google Calendar")
                                            : "\(tasks ? "Allow Google Tasks" : "Show calendar") · \(account.email)")
                }
            }
        }
    }
}

/// Builds without Google sign-in: "Show your calendar" lets the system ask once. After a refusal only Settings allows it.
struct DeviceCalendarButton: View {
    let planner: PlannerModel
    @Environment(\.openURL) private var openURL

    var body: some View {
        switch planner.deviceAccess {
        case .notAsked:
            Button("Show your calendar") { Task { await planner.allowDeviceCalendar() } }.buttonStyle(HouseButtonStyle(primary: true))
        case .denied:
            Button("Open Settings") { if let url = URL(string: UIApplication.openSettingsURLString) { openURL(url) } }.buttonStyle(HouseButtonStyle())
        default: EmptyView()
        }
    }
}

/// Desktop's "Show your Google Calendar": Google asks once, then a sync fills Calendar, Today and To-do.
private struct CalendarAccessButton: View {
    let planner: PlannerModel
    let model: MailModel
    let account: MailAccount
    let title: String
    @Environment(\.webAuthenticationSession) private var browser
    @State private var connecting = false

    var body: some View {
        Button { Task { await allow() } } label: {
            HStack(spacing: 6) {
                if connecting { ProgressView().controlSize(.small).tint(Theme.accentFillInk) }
                Text(connecting ? "Connecting…" : title).lineLimit(1).truncationMode(.middle)
            }
        }
        .buttonStyle(HouseButtonStyle(primary: true))
        .disabled(model.grantingCalendar)
    }

    private func allow() async {
        guard let core = model.core, !model.grantingCalendar else { return }
        model.grantingCalendar = true
        // Mail syncs after the planner, also when the grant was cancelled or failed: the foreground sync waited for it.
        defer { connecting = false; model.grantingCalendar = false; Task { await model.sync() } }
        do {
            let finished = try await model.allowCalendar(account.id, browser: browser, exchanging: { connecting = true })
            guard finished else { return }
            do { try await core.syncGoogle(accountId: account.id) }
            catch { planner.error = error.localizedDescription }
            await planner.reload()
        } catch { planner.error = error.localizedDescription }
    }
}

/// "+ New task", "+ Add task": a quiet line that adds.
private struct AddRow: View {
    let title: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 10) {
                // The task circles' column, so the plus sits over them and the words over the titles.
                Icon("plus").frame(width: 21)
                Text(title).lagomFont(.base)
            }
            .foregroundStyle(Theme.secondary).padding(.horizontal, 8)
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

/// The current time in gold across the schedule.
private struct NowLine: View {
    let now: Date

    var body: some View {
        HStack(spacing: 10) {
            Text(now, format: .dateTime.hour().minute()).lagomFont(.small).monospacedDigit().fixedSize().frame(minWidth: 52, alignment: .leading)
            Capsule().frame(height: 2)
        }
        .foregroundStyle(Theme.now)
        .frame(minHeight: 28)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Now, \(now.formatted(.dateTime.hour().minute()))")
    }
}

/// One schedule line, desktop `agenda_view`: time, the account's bar, the title, and a meeting link.
struct EventRow: View {
    let event: AgendaItem
    var accent: Color?
    var now = Date()

    var body: some View {
        let start = Date(timeIntervalSince1970: TimeInterval(event.startUnix))
        let end = Date(timeIntervalSince1970: TimeInterval(event.endUnix))
        let past = !event.allDay && end < now
        HStack(alignment: .center, spacing: 10) {
            if event.allDay {
                Icon("sun").foregroundStyle(Theme.secondary).frame(width: 52, alignment: .trailing)
                Circle().fill(accent ?? Theme.accent).frame(width: 5, height: 5)
            } else {
                Text(start, format: .dateTime.hour().minute()).lagomFont(.small).monospacedDigit()
                    .foregroundStyle(Theme.secondary).fixedSize().frame(minWidth: 52, alignment: .leading)
                RoundedRectangle(cornerRadius: 1).fill(accent ?? Theme.accent).frame(width: 2, height: 28)
            }
            VStack(alignment: .leading, spacing: 1) {
                Text(event.title.isEmpty ? "(No title)" : event.title).lagomFont(.base).lineLimit(1)
                    .foregroundStyle(past ? Theme.secondary : Theme.ink)
                if let location = event.location, !location.isEmpty {
                    Text(location).lagomFont(.small).foregroundStyle(Theme.secondary).lineLimit(1)
                }
            }
            Spacer(minLength: 0)
            if let link = event.joinUrl.flatMap(URL.init(string:)), ["https", "http"].contains(link.scheme?.lowercased() ?? "") {
                Link(destination: link) { Icon("video").foregroundStyle(Theme.secondary).frame(minWidth: 44, minHeight: 44) }
                    .accessibilityLabel("Join meeting")
            }
        }
        .frame(minHeight: 44)
        .accessibilityElement(children: .combine)
        .accessibilityLabel([event.allDay ? "All day" : nil, event.title.isEmpty ? "(No title)" : event.title, event.location]
            .compactMap { $0?.isEmpty == false ? $0 : nil }.joined(separator: ", "))
        .accessibilityValue(event.allDay ? "" : (start..<max(start, end)).formatted(.interval.hour().minute()))
    }
}

/// How long a tapped tick shows before its task moves to Completed: within motion.md's 300 ms.
private let tickSettle = Duration.milliseconds(280)

/// A task, desktop `task_row`: a completion circle, its title over the source mail's subject, and the due chip.
struct TodoRow: View {
    let todo: Todo
    /// Saves the change; returns once the lists have reloaded.
    let toggle: () async -> Void
    /// Opens the source mail; the subject line is its button.
    let openMail: () -> Void
    var edit: (() -> Void)?
    var words = DateWords()
    /// The tick a tap draws at once, before the row moves (`PlannerModel.toggle`'s settle).
    @State private var ticked: Bool?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let done = ticked ?? todo.done
        HStack(spacing: 10) {
            Button(action: tap) {
                CheckCircle(done: done).frame(width: 44, height: 44).contentShape(Rectangle())
            }
            .buttonStyle(.plain).padding(.horizontal, -11)
            .accessibilityLabel(done ? "Mark as not done" : "Mark as done")
            VStack(alignment: .leading, spacing: 2) {
                let label = Text(todo.title).lagomFont(.base)
                    .strikethrough(done).foregroundStyle(done ? Theme.secondary : Theme.ink)
                if let edit { Button(action: edit) { label }.buttonStyle(.plain).accessibilityHint("Edit task") }
                else { label }
                if let subject = todo.mailSubject {
                    Button(action: openMail) {
                        HStack(spacing: 4) {
                            Icon("mail", size: 14)
                            Text(subject).lagomFont(.small).lineLimit(1).truncationMode(.tail)
                        }
                        // A 44 pt tall target without a taller row, as the completion circle.
                        .foregroundStyle(Theme.secondary).padding(.vertical, 15).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).padding(.vertical, -15)
                    .accessibilityLabel("Open mail: \(subject)")
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if todo.fromMail, todo.mailSubject == nil {
                Icon("mail", label: "From mail").foregroundStyle(Theme.secondary)
            }
            if !done, let due = todo.due.flatMap(words.due) { DueChip(label: due.label, overdue: due.overdue) }
        }
        .padding(.horizontal, 8)
        .frame(minHeight: 46)
        .accessibilityElement(children: .contain)
        .sensoryFeedback(.impact(weight: .light), trigger: ticked) { _, new in new == true }
    }

    private func tap() {
        guard ticked == nil else { return } // one change at a time
        withAnimation(Motion.move(reduceMotion)) { ticked = !todo.done }
        // Saved at once; the reload after the settle clears the tick, or brings the circle back if core refused.
        Task { await toggle(); ticked = nil }
    }
}

/// The completion circle: a hairline ring that fills with Done's pine green and a tick, springing in.
private struct CheckCircle: View {
    let done: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack {
            Circle().strokeBorder(Theme.secondary, lineWidth: 1).opacity(done ? 0 : 1)
            Circle().fill(Theme.done)
                .overlay { Icon("done", size: 15).foregroundStyle(Theme.accentInk) }
                // Under Reduce Motion it only fades.
                .scaleEffect(done || reduceMotion ? 1 : 0.5)
                .opacity(done ? 1 : 0)
        }
        .frame(width: 21, height: 21)
    }
}

/// A due date, desktop's chip: quiet, or red once overdue.
struct DueChip: View {
    let label: String
    var overdue = false

    var body: some View {
        Text(label).lagomFont(.small)
            .foregroundStyle(overdue ? Theme.danger : Theme.secondary)
            .padding(.horizontal, 7).padding(.vertical, 3)
            .background(overdue ? Theme.danger.opacity(0.12) : Theme.subtle, in: RoundedRectangle(cornerRadius: Theme.Radius.key))
            .accessibilityLabel(overdue ? "Overdue, due \(label)" : "Due \(label)")
    }
}

/// The active inline field on the To-do page.
private enum AddField: Hashable {
    case task(Int64), edit(Todo), list

    var isEdit: Bool {
        if case .edit = self { return true }
        return false
    }
}

/// Local task lists, as on the desktop's To-do page. Adding happens where the eye is: the header's New task opens
/// the default list's field, and "New task" ends each list and turns into a field in place, with due chips
/// above the keyboard. Return adds and keeps the field open for the next task; leaving the field keeps its text.
struct TodoView: View {
    let planner: PlannerModel
    let model: MailModel
    let openMail: (Int64?) -> Void
    @State private var showDone: Set<Int64> = []
    /// Rows a swipe just completed or deleted: gone at once, back only if core refuses.
    @State private var leaving: Set<Int64> = []
    @State private var adding: AddField?
    @State private var title = ""
    @State private var due: Date?
    @State private var picking = false
    @FocusState private var focus: AddField?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.railInset) private var railInset

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            // Create at the right end of the header, in the accent as on the Mac; the Duo has it in its column.
            PageTitle(title: "To-do") {
                if railInset == 0 {
                    BarButton(title: "New task", icon: "plus", primary: true, action: newTask).disabled(planner.lists.isEmpty)
                        .keyboardShortcut("t", modifiers: [])
                }
            }
                .pageEdges()
            // Calendar granted but Google Tasks declined or taken back: as the Mac's To-do, ask here.
            if !planner.tasksAccess.isEmpty {
                CalendarAccessButtons(planner: planner, model: model, accounts: planner.tasksAccess, tasks: true)
                    .padding(.bottom, 8).pageEdges(top: false)
            }
            List {
                if planner.allClear { clearDay.plainRow() }
                ForEach(Array(planner.lists.enumerated()), id: \.element.id) { index, list in
                    section(list, index: index)
                }
                newList.padding(.top, 16).plainRow()
            }
            .listStyle(.plain)
            .environment(\.defaultMinListRowHeight, 0)
            .scrollContentBackground(.hidden)
            .scrollDismissesKeyboard(.interactively)
            .pageEdges(top: false)
            // Rows close the gap as they leave for Completed; under Reduce Motion they fade.
            .animation(Motion.move(reduceMotion), value: planner.todos)
            .overlay {
                if planner.lists.isEmpty && adding != .list {
                    EmptyState(icon: "todo", title: "No lists yet.", detail: "Start one with New list.") {
                        HouseButton(title: "New list", icon: "plus") { open(.list) }
                    }
                }
            }
            .refreshable { await planner.reloadTodos() }
        }
        .background(Theme.background)
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if let adding, adding != .list { dueBar }
        }
        .onChange(of: focus) { old, new in
            // Leaving the field, by a tap elsewhere or the keyboard going down, keeps what was typed. Checked a turn
            // later, and only for the field that lost focus: moving to another list's field passes through nil.
            guard new == nil, let old, old == adding else { return }
            Task { @MainActor in if focus == nil, !picking, adding == old { commit() } }
        }
        .onChange(of: picking) { _, now in if !now, let adding { focus = adding } }
        .railColumn(top: { RailButton(title: "New task", icon: "plus", primary: true, action: newTask).disabled(planner.lists.isEmpty) },
                    bottom: { EmptyView() })
    }

    /// The header's New task: the default list's field, in place.
    private func newTask() {
        if let list = planner.defaultList { open(.task(list)) }
    }

    private func section(_ list: TodoList, index: Int) -> some View {
        let all = (planner.todos[list.id] ?? []).filter { !leaving.contains($0.id) }
        let done = all.filter(\.done)
        let expanded = showDone.contains(list.id)
        return Group {
            ListHeading(name: list.name, color: Theme.account(index), open: all.count - done.count)
                .padding(.top, index == 0 && !planner.allClear ? 8 : 24).padding(.bottom, 2)
            ForEach(all.filter { !$0.done }, id: \.id) { row($0) }
            if adding == .task(list.id) { field(.task(list.id)) } else {
                AddRow(title: "New task") { open(.task(list.id)) }
            }
            if !done.isEmpty {
                Button {
                    if expanded { showDone.remove(list.id) } else { showDone.insert(list.id) }
                } label: {
                    HStack(spacing: 10) {
                        Icon(expanded ? "chevron" : "chevron-right", size: 16).frame(width: 21)
                        Text("Completed (\(done.count))").lagomFont(.base)
                    }
                    .foregroundStyle(Theme.secondary).padding(.horizontal, 8)
                    .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityValue(expanded ? "Expanded" : "Collapsed")
                if expanded { ForEach(done, id: \.id) { row($0) } }
            }
        }
        .plainRow()
    }

    /// The clear day as the desktop's empty state: the lists and their New task lines stay below.
    private var clearDay: some View {
        EmptyState(icon: "done", title: "Nothing to do.", detail: "A clear day.")
    }

    @ViewBuilder private var newList: some View {
        if adding == .list { field(.list) } else if !planner.lists.isEmpty {
            AddRow(title: "New list") { open(.list) }
        }
    }

    /// "New task" (or "New list") as a field in place: the circle (or the list dot) where the row will be.
    private func field(_ target: AddField) -> some View {
        HStack(spacing: 10) {
            Group {
                if target == .list { Circle().fill(Theme.line).frame(width: 8, height: 8) }
                else { Circle().strokeBorder(Theme.line, lineWidth: 1).frame(width: 21, height: 21) }
            }
            .frame(width: 21)
            let label = target == .list ? "List name" : target.isEdit ? "Task title" : "New task"
            TextField(label, text: $title)
                .lagomFont(.base, target == .list ? .bold : .regular)
                .foregroundStyle(Theme.ink).tint(Theme.accent)
                .focused($focus, equals: target)
                .submitLabel(target == .list || target.isEdit ? .done : .next)
                .onSubmit(submit)
                .onAppear { focus = target }
                .accessibilityLabel(target == .list ? "New list name" : label)
            if target != .list, let due, let chip = DateWords().due(DateWords().coreDay(due)) {
                DueChip(label: chip.label)
            }
        }
        .padding(.horizontal, 8)
        .frame(minHeight: 46)
    }

    /// Due chips above the keyboard while a task is typed: Today, Tomorrow, or a date.
    private var dueBar: some View {
        let calendar = Calendar.current
        let today = calendar.startOfDay(for: Date())
        let tomorrow = calendar.date(byAdding: .day, value: 1, to: today) ?? today
        let other = due.map { $0 != today && $0 != tomorrow } ?? false
        return HStack(spacing: 8) {
            chip("Today", on: due == today) { due = due == today ? nil : today }
            chip("Tomorrow", on: due == tomorrow) { due = due == tomorrow ? nil : tomorrow }
            chip(other ? DateWords().due(DateWords().coreDay(due!))?.label ?? "Date" : "Date", icon: "calendar", on: other) { picking = true }
                // A paper sheet, not a glass popover: the calendar needs more room than the folded Duo has above the keyboard.
                .sheet(isPresented: $picking) {
                    DatePicker("Due", selection: Binding(get: { due ?? tomorrow }, set: { due = calendar.startOfDay(for: $0); picking = false }),
                               in: today..., displayedComponents: .date)
                        .datePickerStyle(.graphical).tint(Theme.accent).labelsHidden()
                        .padding(.horizontal, 16)
                        .presentationDetents([.medium])
                        .presentationBackground(Theme.background)
                        .duoRail()
                }
            Spacer(minLength: 0)
            IconButton(title: "Close", icon: "close") { focus = nil }
        }
        .padding(.horizontal, 16).padding(.vertical, 4)
        .background(Theme.background)
        .overlay(alignment: .top) { Theme.line.frame(height: 1) }
    }

    private func chip(_ title: String, icon: String? = nil, on: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 6) {
                if let icon { Icon(icon, size: 16) }
                Text(title).lagomFont(.small, .medium).lineLimit(1)
            }
            .foregroundStyle(on ? Theme.accentFillInk : Theme.ink)
            .padding(.horizontal, 10).frame(minHeight: 32)
            .background(on ? Theme.accentFill : Theme.subtle, in: RoundedRectangle(cornerRadius: Theme.Radius.control))
            .frame(minHeight: 44).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Due \(title)")
        .accessibilityAddTraits(on ? .isSelected : [])
    }

    private func open(_ target: AddField) {
        commit()
        if case .edit(let todo) = target { title = todo.title; due = todo.due.flatMap(DateWords().day) }
        adding = target
        focus = target
    }

    /// Return: the task is added and the field stays for the next; an empty Return, or a list name, closes it.
    private func submit() {
        guard case .task(let list)? = adding, !title.trimmingCharacters(in: .whitespaces).isEmpty else {
            commit()
            focus = nil
            return
        }
        let text = title, due = due
        title = ""
        add(text, list: list, due: due)
        // Return gives up focus; taking it back in the same turn keeps the keyboard up.
        focus = .task(list)
    }

    /// Saves what the field holds and closes it.
    private func commit() {
        let text = title.trimmingCharacters(in: .whitespacesAndNewlines)
        switch adding {
        case .task(let list)? where !text.isEmpty: add(text, list: list, due: due)
        case .edit(let todo)?:
            let day = due
            Task { await planner.edit(todo, title: text, due: day) }
        case .list? where !text.isEmpty: Task { await planner.addList(name: text) }
        default: break
        }
        title = ""
        adding = nil
        due = nil
    }

    /// A task core refused comes back into its field, unless that field already holds the next one or its list is
    /// gone; the alert names it either way.
    private func add(_ text: String, list: Int64, due: Date?) {
        Task {
            guard !(await planner.add(title: text, list: list, due: due)), title.isEmpty,
                  adding == nil || adding == .task(list), planner.lists.contains(where: { $0.id == list }) else { return }
            (adding, title, self.due) = (.task(list), text, due)
        }
    }

    @ViewBuilder private func row(_ todo: Todo) -> some View {
        if case .edit(let original) = adding, original.id == todo.id {
            field(.edit(original))
                .onDisappear { if adding == .edit(original), !picking { commit() } }
        } else {
            TodoRow(todo: todo, toggle: { await planner.toggle(todo, settle: tickSettle) },
                    openMail: { Task { if let id = await planner.mail(for: todo) { openMail(id) } } }, edit: { open(.edit(todo)) })
                // Right is Done (Not done in Completed), a long left is Delete, as in Mail; tasks have no Later.
                .modifier(StageSwipe(canDelete: true, enabled: true, canLater: false, doneTitle: todo.done ? "Not done" : "Done") { stage in
                    leaving.insert(todo.id)
                    Task {
                        if stage == .delete { await planner.delete(todo) } else { await planner.toggle(todo) }
                        leaving.remove(todo.id)
                    }
                })
                .accessibilityAction(named: "Delete") { Task { await planner.delete(todo) } }
        }
    }
}

private extension View {
    /// A List row drawn by the page itself: no insets, separator or row background.
    func plainRow() -> some View {
        listRowInsets(EdgeInsets()).listRowSeparator(.hidden).listRowBackground(Color.clear)
    }
}

/// A list's heading on To-do: `● Work  4`, the dot over the task circles and the name over their titles.
// shortcut: the dot colour follows list order; store a colour per list if people ask to choose one.
private struct ListHeading: View {
    let name: String
    let color: Color
    let open: Int

    var body: some View {
        HStack(spacing: 10) {
            Circle().fill(color).frame(width: 8, height: 8).frame(width: 21)
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(name).font(.custom(Theme.Face.display, size: TextSize.base.points, relativeTo: .body)).foregroundStyle(Theme.ink)
                if open > 0 {
                    Text(String(open)).font(.custom(Theme.Face.label, size: TextSize.small.points, relativeTo: .footnote)).foregroundStyle(Theme.secondary)
                }
            }
        }
        .padding(.horizontal, 8)
        .frame(minHeight: 36)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(open > 0 ? "\(name), \(open) open" : name)
        .accessibilityAddTraits(.isHeader)
    }
}

/// Today's New task sheet; To-do adds in place.
struct NewTaskView: View {
    let planner: PlannerModel
    @State var list: Int64?
    @State var due: Date?
    @State private var title = ""
    @State private var saving = false
    @Environment(\.dismiss) private var dismiss
    @FocusState private var focused: Bool

    var body: some View {
        SheetScaffold(title: "New task", cancel: { dismiss() },
                      confirm: SheetConfirm(title: "Add task", systemImage: "checkmark",
                                            disabled: saving || list == nil || title.trimmingCharacters(in: .whitespaces).isEmpty, action: save)) {
            VStack(spacing: 0) {
                FieldRow(label: "Task") {
                    TextField("", text: $title).focused($focused).submitLabel(.done).onSubmit(save).accessibilityLabel("Task")
                }
                if planner.lists.count > 1 {
                    FieldRow(label: "List") {
                        MenuPicker(title: "List", value: planner.lists.first { $0.id == list }?.name ?? "", selection: $list) {
                            ForEach(planner.lists, id: \.id) { Text($0.name).tag(Optional($0.id)) }
                        }
                    }
                }
                FieldRow(label: "Due") {
                    HStack {
                        if let date = due {
                            DatePicker("Due", selection: Binding(get: { date }, set: { due = $0 }), displayedComponents: .date).labelsHidden()
                        }
                        Spacer()
                        Toggle("Due date", isOn: Binding(get: { due != nil }, set: { due = $0 ? (due ?? Date()) : nil })).labelsHidden()
                    }
                }
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 16)
        }
        .onAppear { focused = true }
        .presentationDetents([.medium, .large])
    }

    private func save() {
        guard let list, !saving else { return }
        saving = true
        Task {
            if await planner.add(title: title, list: list, due: due) { dismiss() }
            saving = false
        }
    }
}

/// The Mac's New event sheet (`new_event.rs`): the same fields, words and defaults, with the system date and time pickers.
struct NewEventView: View {
    let planner: PlannerModel
    @State private var title = ""
    @State private var start: Date
    @State private var end: Date
    @State private var allDay = false
    @State private var meet = false
    /// The calendar shown when the sheet opened, or the one picked since. Kept by identity: a sync may reorder the
    /// list, and Save must not move the event to whichever calendar is first by then.
    @State private var choice: EventCalendar?
    @State private var guests = ""
    @State private var details = ""
    @State private var location = ""
    @State private var alert = EventAlert.standard
    @State private var error: String?
    @State private var saving = false
    @Environment(\.dismiss) private var dismiss
    @FocusState private var focused: Bool

    init(planner: PlannerModel, day: Date) {
        self.planner = planner
        let times = PlannerModel.newEventTimes(day: day)
        _start = State(initialValue: times.start)
        _end = State(initialValue: times.end)
        _choice = State(initialValue: planner.eventCalendars.first)
    }

    var body: some View {
        let calendars = planner.eventCalendars
        SheetScaffold(title: "New event", cancelDisabled: saving, cancel: { dismiss() },
                      confirm: SheetConfirm(title: "Save event", systemImage: "checkmark", disabled: saving || calendars.isEmpty, action: save)) {
            ScrollView {
                VStack(spacing: 0) {
                    FieldRow(label: "Title", labelWidth: 84) {
                        TextField("Event title", text: $title).focused($focused).submitLabel(.done).accessibilityLabel("Title")
                    }
                    FieldRow(label: "Date", labelWidth: 84) { picker("Date", $start, .date) }
                    if !allDay { FieldRow(label: "Start", labelWidth: 84) { picker("Start", $start, .hourAndMinute) } }
                    FieldRow(label: allDay ? "Last day" : "End date", labelWidth: 84) { picker(allDay ? "Last day" : "End date", $end, .date) }
                    if !allDay { FieldRow(label: "End", labelWidth: 84) { picker("End", $end, .hourAndMinute) } }
                    toggle("All day", icon: "sun", $allDay)
                    // Alert and Location after All day, in the Mac's order.
                    FieldRow(label: "Alert", labelWidth: 84) {
                        MenuPicker(title: "Alert", value: alert.title, selection: $alert) {
                            ForEach(EventAlert.allCases, id: \.self) { Text($0.title).tag($0) }
                        }
                    }
                    FieldRow(label: "Location", labelWidth: 84) {
                        TextField("Location (optional)", text: $location).textContentType(.fullStreetAddress).accessibilityLabel("Location")
                    }
                    // A calendar that left the list (a sync) asks for a choice instead of picking another one.
                    let current = target
                    if calendars.count > 1 || current == nil {
                        FieldRow(label: "Calendar", labelWidth: 84) {
                            MenuPicker(title: "Calendar", value: current?.label ?? "Choose a calendar",
                                       selection: Binding(get: { current }, set: { choice = $0 })) {
                                if current == nil { Text("Choose a calendar").tag(EventCalendar?.none) }
                                ForEach(calendars, id: \.self) { Text($0.label).tag(Optional($0)) }
                            }
                        }
                    } else if let only = calendars.first {
                        FieldRow(label: "Calendar", labelWidth: 84) { Text(only.label).foregroundStyle(Theme.secondary).lineLimit(1) }
                    }
                    toggle("Add Google Meet", icon: "video", $meet)
                    FieldRow(label: "Guests", labelWidth: 84) {
                        TextField("Email addresses (optional)", text: $guests)
                            .keyboardType(.emailAddress).textInputAutocapitalization(.never).autocorrectionDisabled()
                            .accessibilityLabel("Guests, email addresses (optional)")
                    }
                    FieldRow(label: "Description", labelWidth: 84) {
                        TextField("Description (optional)", text: $details, axis: .vertical).lineLimit(1...6).accessibilityLabel("Description")
                    }
                    if Storage.demo && meet {
                        Text("Demo: no meeting link or invitations will be created").lagomFont(.small).foregroundStyle(Theme.secondary)
                            .frame(maxWidth: .infinity, alignment: .leading).padding(.top, 12)
                    }
                    if let error {
                        Text(error).lagomFont(.base).foregroundStyle(Theme.danger)
                            .frame(maxWidth: .infinity, alignment: .leading).padding(.top, 12)
                    }
                }
                .padding(.horizontal, 16)
                .disabled(saving)
            }
            .scrollDismissesKeyboard(.interactively)
        }
        // An event moves as a whole: a later start keeps its length, as Apple's Calendar does.
        .onChange(of: start) { old, new in end = end.addingTimeInterval(new.timeIntervalSince(old)) }
        .onAppear {
            focused = Storage.newEventScreen == nil
            if Storage.newEventScreen == "filled" || Storage.newEventScreen == "saved" {
                (title, guests, details) = ("Coffee with Johan", "johan@ek.example", "The invoice, and the coffee machine.")
                start = Calendar.current.date(bySettingHour: 12, minute: 15, second: 0, of: start) ?? start
                if Storage.newEventScreen == "saved" { Task { try? await Task.sleep(for: .seconds(1)); save() } }
            }
        }
        .interactiveDismissDisabled(saving)
        .presentationDetents([.large])
    }

    /// The chosen calendar as the list has it now: by account and calendar, so a rename keeps it.
    private var target: EventCalendar? {
        planner.eventCalendars.first { $0.account == choice?.account && $0.calendar == choice?.calendar }
    }

    private func picker(_ label: String, _ value: Binding<Date>, _ parts: DatePickerComponents) -> some View {
        DatePicker(label, selection: value, displayedComponents: parts).labelsHidden().accessibilityLabel(label)
    }

    /// Desktop `toggle_row`: the label, its icon, and the switch.
    private func toggle(_ label: String, icon: String, _ isOn: Binding<Bool>) -> some View {
        Toggle(isOn: isOn) {
            HStack(spacing: 8) {
                Icon(icon).foregroundStyle(Theme.secondary)
                Text(label).lagomFont(.base).foregroundStyle(Theme.ink)
            }
        }
        .tint(Theme.accentFill)
        .frame(minHeight: 50)
        .overlay(alignment: .bottom) { Theme.line.frame(height: 1) }
    }

    private func save() {
        guard !saving else { return }
        guard let target else {
            error = "Choose a calendar"
            return
        }
        saving = true
        error = nil
        let form = PlannerModel.eventForm(title: title, allDay: allDay, start: start, end: end, guests: guests, description: details, meet: meet,
                                          location: location, alert: alert)
        Task {
            error = await planner.createEvent(form, in: target)
            saving = false
            if error == nil { dismiss() }
        }
    }
}

/// Calendar, desktop `week.rs`: Day, Week and Month. Day is one day's hours under its week strip, as Spark on the Duo.
/// An iPad shows Week and Month as the desktop grids. A phone shows Week as a seven-day list, since seven columns at
/// 393 pt are 45 pt wide, too narrow for a title; and Month as Apple Calendar's dots over the chosen day's events.
struct CalendarView: View {
    let planner: PlannerModel
    let model: MailModel
    /// Shows Mail, where "Email guests" opens its new message.
    let openMail: () -> Void
    @Environment(\.horizontalSizeClass) private var width
    @Environment(\.railInset) private var railInset
    private static let hour: CGFloat = 60
    private static let gutter: CGFloat = 48
    private let calendar = Calendar.current
    @State private var position = ScrollPosition(edge: .top)
    @State private var allDayHeight: CGFloat = 0
    @State private var newEvent = false
    @State private var demoSheetShown = false

    /// A landscape Pro Max is regular width too; only iPad gets the desktop grids.
    private var wide: Bool { width == .regular && UIDevice.current.userInterfaceIdiom == .pad }

    var body: some View {
        let byDay = Dictionary(grouping: planner.range, by: \.day)
        VStack(alignment: .leading, spacing: 8) {
            header
            if planner.span == .day { strip }
            // Without Google sign-in no Google button can work: the device's calendars are offered instead.
            let access = planner.deviceAccess == nil ? planner.calendarAccess + model.accounts.filter(\.googleHostedPassword) : []
            if !planner.calendarConnected && planner.range.isEmpty, let device = planner.deviceAccess {
                EmptyState(icon: "calendar", title: device == .denied ? "Calendar access is off." : "Calendar is not connected.",
                           detail: device == .denied ? "Allow calendar access in Settings to see your events here."
                               : "lagom reads the calendars on this device. Nothing leaves it.") {
                    DeviceCalendarButton(planner: planner)
                }
                .frame(maxHeight: .infinity)
            } else if !planner.calendarConnected && planner.range.isEmpty, let account = access.first {
                EmptyState(icon: "calendar", title: "Calendar is not connected.",
                           detail: access.count == 1 ? "Google asks once for access to \(account.email)." : "Google asks once for each account.") {
                    CalendarAccessButtons(planner: planner, model: model, accounts: access)
                }
                .frame(maxHeight: .infinity)
            } else if !planner.calendarConnected && planner.range.isEmpty && planner.calendarGranted {
                EmptyState(icon: "calendar", title: "Calendar not synced yet.", detail: "Your calendar shows here after the next sync.")
                    .frame(maxHeight: .infinity)
            } else if !planner.calendarConnected && planner.range.isEmpty {
                EmptyState(icon: "calendar", title: "Calendar needs a Google account.",
                           detail: "Add a Google account to see your calendar here.")
                    .frame(maxHeight: .infinity)
            } else {
                if !access.isEmpty {
                    CalendarAccessButtons(planner: planner, model: model, accounts: access)
                }
                // Beside events an earlier Google sign-in cached.
                DeviceCalendarButton(planner: planner)
                switch planner.span {
                case .day: hours(days: [planner.anchor], byDay: byDay)
                case .week: if wide { hours(days: planner.span.grid(planner.anchor), byDay: byDay) } else { weekList(byDay) }
                case .month: if wide { monthGrid(byDay) } else { monthList(byDay) }
                }
            }
        }
        .pageEdges()
        .background(Theme.background)
        .task { await planner.reloadRange() }
        .sheet(isPresented: $newEvent) { NewEventView(planner: planner, day: newEventDay).duoRail() }
        .task(id: planner.eventCalendars.isEmpty) {
            guard !planner.eventCalendars.isEmpty, Storage.newEventScreen != nil, !demoSheetShown else { return }
            demoSheetShown = true
            try? await Task.sleep(for: .seconds(2.5)) // a sheet asked for during the launch hand-over is dropped
            newEvent = true
        }
        .railColumn(top: {
            VStack(spacing: 8) {
                // New event at the top, as New task on To-do and New message in Mail.
                if !planner.eventCalendars.isEmpty {
                    RailButton(title: "New event", icon: "plus", primary: true) { newEvent = true }.padding(.bottom, 8)
                }
                RailButton(title: "Previous \(unit)", icon: "chevron-left") { move(-1) }
                RailButton(title: "Today", icon: "calendar") { move(0) }
                RailButton(title: "Next \(unit)", icon: "chevron-right") { move(1) }
            }
        }, bottom: { EmptyView() })
    }

    private var unit: String { planner.span.rawValue.lowercased() }

    private func move(_ delta: Int) { Task { await planner.move(delta) } }

    private func open(_ span: CalendarSpan, _ day: Date) { Task { await planner.show(span, at: day) } }

    /// Desktop `new_event_default`: the day shown or chosen; in Week today when it is in the week, else its Monday.
    private var newEventDay: Date {
        guard planner.span == .week else { return planner.anchor }
        return planner.span.grid(planner.anchor).contains { calendar.isDateInToday($0) } ? .now : planner.rangeStart
    }

    /// The week as seven tappable days, Spark's strip: the chosen day in the accent circle, today in the accent.
    private var strip: some View {
        HStack(spacing: 0) {
            ForEach(planner.span.grid(planner.anchor), id: \.self) { day in
                let chosen = calendar.isDate(day, inSameDayAs: planner.anchor)
                let today = calendar.isDateInToday(day)
                Button { open(.day, day) } label: {
                    VStack(spacing: 4) {
                        Text(day, format: .dateTime.weekday(.narrow)).lagomFont(.small).foregroundStyle(Theme.secondary)
                        Text(day, format: .dateTime.day()).lagomFont(.title).monospacedDigit()
                            .foregroundStyle(chosen ? Theme.accentInk : today ? Theme.accent : day < calendar.startOfDay(for: .now) ? Theme.secondary : Theme.ink)
                            .frame(width: 40, height: 40)
                            .background(chosen ? Theme.accent : .clear, in: Circle())
                    }
                    .frame(maxWidth: .infinity, minHeight: 44).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(day.formatted(.dateTime.weekday(.wide).day().month(.wide)))
                .accessibilityAddTraits(chosen ? [.isSelected, .isButton] : .isButton)
            }
        }
    }

    private var header: some View {
        // The month a week belongs to is its Thursday's, as ISO weeks count.
        let thursday = calendar.date(byAdding: .day, value: 3, to: PlannerModel.monday(planner.anchor)) ?? planner.anchor
        let title = DateWords().monthTitle(planner.span == .week ? thursday : planner.anchor)
        // Desktop's ISO week after the month, except in Month.
        let week = planner.span == .month ? nil : "Week \(Calendar(identifier: .iso8601).component(.weekOfYear, from: thursday))"
        func heading(week: String?) -> some View {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                PageTitleText(text: title.month)
                if let year = title.year { Text(year).lagomFont(.subject).foregroundStyle(Theme.secondary) }
                if let week { Text(week).font(.custom(Theme.Face.label, size: 13, relativeTo: .footnote)).foregroundStyle(Theme.secondary) }
            }
            .lineLimit(1)
            .accessibilityElement(children: .combine).accessibilityAddTraits(.isHeader)
        }
        let stackedHeading = VStack(alignment: .leading, spacing: 2) {
            PageTitleText(text: title.month)
            if let year = title.year { Text(year).lagomFont(.subject).foregroundStyle(Theme.secondary) }
        }
        .lineLimit(1)
        .accessibilityElement(children: .combine).accessibilityAddTraits(.isHeader)
        let picker = Picker("Calendar view", selection: Binding(get: { planner.span }, set: { open($0, planner.anchor) })) {
            ForEach(CalendarSpan.allCases) { Text($0.rawValue).tag($0) }
        }
        .pickerStyle(.segmented)
        let periodButtons = HStack(spacing: 8) {
            BarButton(title: "Previous \(unit)", icon: "chevron-left") { move(-1) }
            Button { move(0) } label: {
                Text("Today").lagomFont(.base, .medium).lineLimit(1).fixedSize()
                    .padding(.horizontal, 16).frame(minWidth: 44, minHeight: 44).contentShape(Capsule())
            }
            .buttonStyle(.plain).foregroundStyle(Theme.ink).modifier(RailGlass(shape: Capsule())).keyboardShortcut("t", modifiers: [])
            BarButton(title: "Next \(unit)", icon: "chevron-right") { move(1) }
        }
        func row(week: String?, picker inline: Bool) -> some View {
            HStack(spacing: 8) {
                heading(week: week).layoutPriority(1)
                Spacer(minLength: 8)
                // On the Duo these are in the column.
                if railInset == 0 { periodButtons }
                // Desktop's order: the view switch after the period buttons, then the accent New event.
                if inline { picker.fixedSize() }
                if railInset == 0 && !planner.eventCalendars.isEmpty {
                    BarButton(title: "New event", icon: "plus", primary: true) { newEvent = true }.keyboardShortcut("n", modifiers: [])
                }
            }
            .frame(minHeight: 44)
        }
        // One line where it fits, as desktop; narrower screens drop the picker, then stack the heading above the buttons.
        return ViewThatFits(in: .horizontal) {
            row(week: week, picker: true)
            row(week: nil, picker: true)
            VStack(spacing: 8) { row(week: week, picker: false); picker }
            VStack(spacing: 8) { row(week: nil, picker: false); picker }
            VStack(alignment: .leading, spacing: 8) {
                ViewThatFits(in: .horizontal) {
                    heading(week: week)
                    heading(week: nil)
                    stackedHeading
                }
                if railInset == 0 {
                    HStack(spacing: 8) {
                        periodButtons
                        Spacer(minLength: 8)
                        if !planner.eventCalendars.isEmpty {
                            BarButton(title: "New event", icon: "plus", primary: true) { newEvent = true }.keyboardShortcut("n", modifiers: [])
                        }
                    }
                    .frame(minHeight: 44)
                }
                picker
            }
        }
    }

    /// Day's one column, or the iPad week: the desktop hour grid with all-day events above.
    @ViewBuilder private func hours(days: [Date], byDay: [String: [AgendaItem]]) -> some View {
        let words = DateWords()
        let today = calendar.startOfDay(for: .now)
        if days.count > 1 {
            HStack(spacing: 0) {
                Color.clear.frame(width: Self.gutter, height: 1)
                ForEach(days, id: \.self) { WeekDayHead(day: $0).frame(maxWidth: .infinity, alignment: .leading) }
            }
        }
        let allDay = days.map { day in (byDay[words.coreDay(day)] ?? []).filter(\.allDay) }
        if allDay.contains(where: { !$0.isEmpty }) {
            let row = HStack(alignment: .top, spacing: 0) {
                Text("All day").lagomFont(.small).foregroundStyle(Theme.secondary).frame(width: Self.gutter, alignment: .leading)
                ForEach(allDay.indices, id: \.self) { i in
                    VStack(spacing: 3) {
                        ForEach(Array(zip(eventKeys(allDay[i]), allDay[i])), id: \.0) { _, event in
                            WeekEvent(event: event, accent: accountAccent(model.accounts, event.account), compact: true,
                                      past: days[i] < today, model: model, openMail: openMail)
                        }
                    }
                    .padding(.horizontal, 2).frame(maxWidth: .infinity, alignment: .top)
                }
            }
            // Many all-day events scroll in a band, as desktop's 150 px strip, so the hours stay visible.
            ScrollView { row.onGeometryChange(for: CGFloat.self) { $0.size.height } action: { allDayHeight = $0 } }
                .frame(height: min(allDayHeight, 110)).scrollBounceBehavior(.basedOnSize)
        }
        grid(days: days, byDay: byDay)
    }

    private func grid(days: [Date], byDay: [String: [AgendaItem]]) -> some View {
        let words = DateWords()
        let blocks = days.map { weekBlocks(byDay[words.coreDay($0)] ?? [], day: $0, calendar: calendar) }
        let first = firstHour(blocks.joined())
        return ScrollView {
                HStack(alignment: .top, spacing: 0) {
                    VStack(spacing: 0) {
                        // One plain "13:00" in the "All day" label's face and colour, in this device's clock.
                        ForEach(0..<24, id: \.self) { hour in
                            // A fixed date: on a daylight-saving day one hour is missing or repeated.
                            Text(calendar.date(from: DateComponents(year: 2026, month: 1, day: 1, hour: hour)) ?? .now, format: .dateTime.hour().minute())
                                .lagomFont(.small).monospacedDigit().foregroundStyle(Theme.secondary)
                                .lineLimit(1).minimumScaleFactor(0.6) // "12:00 PM" must fit the gutter on one line
                                .padding(.trailing, 8)
                                .frame(width: Self.gutter, height: Self.hour, alignment: .topTrailing).offset(y: -8)
                        }
                    }
                    .accessibilityHidden(true)
                    ForEach(days.indices, id: \.self) { i in
                        column(day: days[i], events: byDay[words.coreDay(days[i])] ?? [], blocks: blocks[i])
                    }
                }
                .padding(.top, 12)
                .overlay(alignment: .topLeading) { NowLine24(days: days, hour: Self.hour, gutter: Self.gutter).padding(.top, 12) }
        }
        .scrollPosition($position)
        .task(id: "\(days.first ?? .now) \(days.count) \(first)") { position.scrollTo(y: CGFloat(first) * Self.hour) }
        .refreshable { await planner.reloadAgenda() }
    }

    private func column(day: Date, events: [AgendaItem], blocks: [WeekBlock]) -> some View {
        let keys = eventKeys(events)
        return GeometryReader { geo in
            ZStack(alignment: .topLeading) {
                dayFill(day)
                ForEach(0..<24, id: \.self) { hour in
                    Rectangle().fill(Theme.line).frame(height: 1).offset(y: CGFloat(hour) * Self.hour)
                }
                Rectangle().fill(Theme.line).frame(width: 1)
                // Keyed by the event, not its position, so an open popover stays on its event across a refresh.
                ForEach(Array(zip(blocks.map { keys[$0.index] }, blocks)), id: \.0) { _, block in
                    let width = (geo.size.width - 3) / CGFloat(block.lanes)
                    WeekEvent(event: events[block.index], accent: accountAccent(model.accounts, events[block.index].account),
                              compact: block.end - block.start < 45, past: day < calendar.startOfDay(for: .now), model: model, openMail: openMail)
                        .frame(width: width - 2, height: CGFloat(block.end - block.start) * Self.hour / 60 - 2)
                        .offset(x: 3 + CGFloat(block.lane) * width, y: CGFloat(block.start) * Self.hour / 60 + 1)
                }
            }
        }
        .frame(maxWidth: .infinity).frame(height: 24 * Self.hour)
    }

    /// Desktop `column_fill`: today in a trace of the accent, weekends in the subtle paper.
    private func dayFill(_ day: Date) -> Color {
        calendar.isDateInToday(day) ? Theme.accent.opacity(0.06) : (calendar.component(.weekday, from: day) + 5) % 7 >= 5 ? Theme.subtle : Theme.background
    }

    /// A phone's Week: each day's heading over its events.
    private func weekList(_ byDay: [String: [AgendaItem]]) -> some View {
        let words = DateWords()
        return ScrollView {
            LazyVStack(alignment: .leading, spacing: 12) {
                ForEach(planner.span.grid(planner.anchor), id: \.self) { day in
                    dayEvents(day, byDay[words.coreDay(day)] ?? [])
                }
            }
            .padding(.bottom, 16)
        }
        .refreshable { await planner.reloadAgenda() }
    }

    /// A day's heading, which opens Day, over its events as Today lists them, with the now line in today's.
    private func dayEvents(_ day: Date, _ events: [AgendaItem]) -> some View {
        TimelineView(.everyMinute) { context in dayEvents(day, events, now: context.date) }
    }

    private func dayEvents(_ day: Date, _ events: [AgendaItem], now: Date) -> some View {
        let today = calendar.isDate(day, inSameDayAs: now)
        // Before the first timed event still to start, as on Today.
        let nowIndex = today ? events.firstIndex { !$0.allDay && Date(timeIntervalSince1970: TimeInterval($0.startUnix)) > now } ?? events.count : nil
        return VStack(alignment: .leading, spacing: 4) {
            Button { open(.day, day) } label: {
                HStack(spacing: 6) {
                    Text(DateWords().dayTitle(DateWords().coreDay(day))).lagomFont(.base, .medium)
                        .foregroundStyle(today ? Theme.accent : day < calendar.startOfDay(for: now) ? Theme.secondary : Theme.ink)
                    Icon("chevron-right", size: 14).foregroundStyle(Theme.secondary)
                }
                .frame(minHeight: 44).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(day.formatted(.dateTime.weekday(.wide).day().month(.wide)))
            .accessibilityHint("Opens the day")
            .accessibilityAddTraits(.isHeader)
            if events.isEmpty {
                Text("Nothing scheduled.").lagomFont(.small).foregroundStyle(Theme.secondary)
            }
            ForEach(Array(zip(eventKeys(events), events.indices)), id: \.0) { _, i in
                if i == nowIndex { NowLine(now: now) }
                AgendaRow(event: events[i], now: now, model: model, openMail: openMail)
            }
            if nowIndex == events.count && !events.isEmpty { NowLine(now: now) }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    /// The iPad's Month, desktop `calendar_month`: six weeks from a Monday, up to three titles a day and a count of
    /// the rest. A day opens Day.
    private func monthGrid(_ byDay: [String: [AgendaItem]]) -> some View {
        let days = planner.span.grid(planner.anchor)
        let words = DateWords()
        let month = calendar.component(.month, from: planner.anchor)
        return VStack(spacing: 0) {
            HStack(spacing: 0) {
                ForEach(days.prefix(7), id: \.self) { day in
                    Text(day, format: .dateTime.weekday(.abbreviated)).lagomFont(.small).foregroundStyle(Theme.secondary)
                        .padding(6).frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            .accessibilityHidden(true)
            ForEach(0..<days.count / 7, id: \.self) { row in
                HStack(spacing: 0) {
                    ForEach(days[row * 7..<row * 7 + 7], id: \.self) { day in
                        monthCell(day, events: byDay[words.coreDay(day)] ?? [], inMonth: calendar.component(.month, from: day) == month)
                    }
                }
                .frame(maxHeight: .infinity)
            }
        }
        .frame(maxHeight: .infinity)
        .padding(.bottom, 16)
    }

    private func monthCell(_ day: Date, events: [AgendaItem], inMonth: Bool) -> some View {
        let today = calendar.isDateInToday(day)
        let cell = monthLines(events)
        return Button { open(.day, day) } label: {
            VStack(alignment: .leading, spacing: 2) {
                // Desktop `day_number_ink`: other months' days in the quiet ink.
                Text(day, format: .dateTime.day()).lagomFont(.small, .medium).monospacedDigit()
                    .foregroundStyle(today ? Theme.accentInk : inMonth ? Theme.ink : Theme.secondary)
                    .frame(width: 24, height: 24)
                    .background(today ? Theme.accent : .clear, in: Circle())
                ForEach(Array(zip(eventKeys(cell.lines), cell.lines)), id: \.0) { _, event in
                    HStack(spacing: 4) {
                        RoundedRectangle(cornerRadius: 1).fill(accountAccent(model.accounts, event.account) ?? Theme.accent).frame(width: 2, height: 12)
                        Text(event.title.isEmpty ? "(No title)" : event.title).lagomFont(.small).foregroundStyle(Theme.ink).lineLimit(1)
                    }
                }
                if cell.more > 0 {
                    Text("+\(cell.more) more").font(.custom(Theme.Face.label, size: 11, relativeTo: .caption)).foregroundStyle(Theme.secondary)
                }
            }
            .padding(4)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .background(dayFill(day))
            .border(Theme.line, width: 0.5)
            .clipped()
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(day.formatted(.dateTime.weekday(.wide).day().month(.wide)))
        // The titles the cell shows, as a sighted user scans them.
        .accessibilityValue(events.isEmpty ? "No events"
            : (cell.lines.map { $0.title.isEmpty ? "(No title)" : $0.title } + (cell.more > 0 ? ["\(cell.more) more"] : [])).joined(separator: ", "))
        .accessibilityHint("Opens the day")
    }

    /// A phone's Month, as Apple Calendar: the days with a dot under each busy one, and the chosen day's events below.
    /// Another day becomes the chosen one; the chosen day again, or its heading, opens Day.
    private func monthList(_ byDay: [String: [AgendaItem]]) -> some View {
        let days = planner.span.grid(planner.anchor)
        let words = DateWords()
        let month = calendar.component(.month, from: planner.anchor)
        let columns = Array(repeating: GridItem(.flexible(), spacing: 0), count: 7)
        return ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                LazyVGrid(columns: columns, spacing: 4) {
                    // Column indexes, not dates: the first week's days below share those dates, and a repeated id drops that row.
                    ForEach(days.prefix(7).indices, id: \.self) { column in
                        Text(days[column], format: .dateTime.weekday(.narrow)).lagomFont(.small).foregroundStyle(Theme.secondary).accessibilityHidden(true)
                    }
                    ForEach(days, id: \.self) { day in
                        let chosen = calendar.isDate(day, inSameDayAs: planner.anchor)
                        let today = calendar.isDateInToday(day)
                        let inMonth = calendar.component(.month, from: day) == month
                        let weekend = (calendar.component(.weekday, from: day) + 5) % 7 >= 5
                        let busy = !(byDay[words.coreDay(day)] ?? []).isEmpty
                        Button { open(chosen ? .day : .month, day) } label: {
                            VStack(spacing: 2) {
                                Text(day, format: .dateTime.day()).lagomFont(.base).monospacedDigit()
                                    .foregroundStyle(chosen ? Theme.accentInk : today ? Theme.accent : inMonth && !weekend ? Theme.ink : Theme.secondary)
                                    .frame(width: 36, height: 36)
                                    .background(chosen ? Theme.accent : .clear, in: Circle())
                                    .opacity(inMonth || chosen ? 1 : 0.6)
                                Circle().fill(busy ? Theme.secondary : .clear).frame(width: 5, height: 5)
                            }
                            .frame(maxWidth: .infinity, minHeight: 48).contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(day.formatted(.dateTime.weekday(.wide).day().month(.wide)))
                        .accessibilityValue(busy ? "Has events" : "")
                        .accessibilityHint(chosen ? "Opens the day" : "")
                        .accessibilityAddTraits(chosen ? [.isSelected, .isButton] : .isButton)
                    }
                }
                Rectangle().fill(Theme.line).frame(height: 1)
                dayEvents(planner.anchor, byDay[words.coreDay(planner.anchor)] ?? [])
            }
            .padding(.bottom, 16)
        }
        .refreshable { await planner.reloadAgenda() }
    }
}

/// A list line, `EventRow`, that opens the event's details as a block on the grid does.
private struct AgendaRow: View {
    let event: AgendaItem
    let now: Date
    let model: MailModel
    let openMail: () -> Void
    @State private var shown = false

    var body: some View {
        // The row's own Join link keeps its tap; the rest of the row opens the details.
        EventRow(event: event, accent: accountAccent(model.accounts, event.account), now: now)
            .contentShape(Rectangle())
            .onTapGesture { shown = true }
            .accessibilityAddTraits(.isButton)
            .accessibilityAction { shown = true }
            .popover(isPresented: $shown) { EventDetail(event: event, model: model, openMail: openMail) { shown = false } }
    }
}

/// ForEach keys from everything the grid shows of an event, not where it sits. Copies that differ in
/// nothing shown are numbered to stay unique; if they swap numbers, the popover still shows the same content.
private func eventKeys(_ events: [AgendaItem]) -> [[String?]] {
    var seen: [[String?]: Int] = [:]
    return events.map { e in
        let key: [String?] = [e.account, e.calendar, "\(e.startUnix)", "\(e.endUnix)", e.title, e.location, e.joinUrl]
        seen[key, default: 0] += 1
        return key + ["\(seen[key]!)"]
    }
}

/// "Mon 9", weekends quieter, today in the accent circle.
private struct WeekDayHead: View {
    let day: Date

    var body: some View {
        let today = Calendar.current.isDateInToday(day)
        // Past days and weekends in the quiet ink, as desktop `day_number_ink`.
        let quiet = (Calendar.current.component(.weekday, from: day) + 5) % 7 >= 5 || day < Calendar.current.startOfDay(for: .now)
        HStack(spacing: 6) {
            Text(day, format: .dateTime.weekday(.abbreviated)).lagomFont(.base).foregroundStyle(Theme.secondary)
            Text(day, format: .dateTime.day()).lagomFont(.title)
                .foregroundStyle(today ? Theme.accentInk : quiet ? Theme.secondary : Theme.ink)
                .frame(minWidth: 32, minHeight: 32)
                .background(today ? Theme.accent : .clear, in: Circle())
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(day.formatted(.dateTime.weekday(.wide).day().month(.wide)))
        .accessibilityAddTraits(.isHeader)
    }
}

/// An event on the grid, desktop `event_block`: the account's tint and bar, the title, then the time. Tap shows its details.
private struct WeekEvent: View {
    let event: AgendaItem
    let accent: Color?
    let compact: Bool
    /// Events on past days recede, as desktop `day_opacity`.
    let past: Bool
    let model: MailModel
    let openMail: () -> Void
    @State private var shown = false

    var body: some View {
        let tint = accent ?? Theme.accent
        let start = Date(timeIntervalSince1970: TimeInterval(event.startUnix))
        let end = Date(timeIntervalSince1970: TimeInterval(event.endUnix))
        let title = event.title.isEmpty ? "(No title)" : event.title
        Button { shown = true } label: {
            VStack(alignment: .leading, spacing: 1) {
                Text(compact && !event.allDay ? "\(title) · \(start.formatted(.dateTime.hour().minute()))" : title)
                    .lagomFont(.small, .medium).foregroundStyle(Theme.ink).lineLimit(compact ? 1 : 2)
                if !compact && !event.allDay {
                    Text(start.formatted(.dateTime.hour().minute())).lagomFont(.small).monospacedDigit().foregroundStyle(Theme.secondary).lineLimit(1)
                }
            }
            .padding(.horizontal, 5).padding(.vertical, 2)
            .frame(maxWidth: .infinity, maxHeight: event.allDay ? nil : .infinity, alignment: .topLeading)
            .background(tint.opacity(0.14), in: RoundedRectangle(cornerRadius: 4))
            .overlay(alignment: .leading) { Rectangle().fill(tint).frame(width: 2) }
            .clipShape(RoundedRectangle(cornerRadius: 4))
            .contentShape(Rectangle())
            .opacity(past ? 0.55 : 1)
        }
        .buttonStyle(.plain)
        .accessibilityLabel([event.allDay ? "All day" : nil, title, event.location].compactMap { $0?.isEmpty == false ? $0 : nil }.joined(separator: ", "))
        .accessibilityValue(event.allDay ? "" : (start..<max(start, end)).formatted(.interval.hour().minute()))
        .popover(isPresented: $shown) { EventDetail(event: event, model: model, openMail: openMail) { shown = false } }
    }
}

/// An event's details in a popover, the Mac's event panel: time, place, calendar, Join and the guests.
private struct EventDetail: View {
    let event: AgendaItem
    let model: MailModel
    let openMail: () -> Void
    let close: () -> Void
    /// "Email guests" recipients; empty hides the button.
    @State private var recipients: [String] = []

    var body: some View {
        let start = Date(timeIntervalSince1970: TimeInterval(event.startUnix))
        let end = Date(timeIntervalSince1970: TimeInterval(event.endUnix))
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                Text(event.title.isEmpty ? "(No title)" : event.title).font(.custom(Theme.Face.display, size: TextSize.title.points, relativeTo: .headline))
                Text(event.allDay ? "All day" : (start..<max(start, end)).formatted(.interval.weekday().day().month().hour().minute()))
                    .lagomFont(.small).foregroundStyle(Theme.secondary)
                if let location = event.location, !location.isEmpty { Text(location).lagomFont(.base) }
                Text(event.calendar).lagomFont(.small).foregroundStyle(Theme.secondary)
                if let link = event.joinUrl.flatMap(URL.init(string:)), ["https", "http"].contains(link.scheme?.lowercased() ?? "") {
                    Link(destination: link) { ButtonLabel(title: "Join meeting", icon: "video") }.buttonStyle(HouseButtonStyle())
                }
                guests
            }
            .padding(16).frame(minWidth: 280, alignment: .leading)
        }
        .scrollBounceBehavior(.basedOnSize)
        .presentationCompactAdaptation(.popover)
        // Again when a sync changes the guests while the details are open.
        .task(id: event.guests) {
            // The old list's recipients go at once, so the button never writes to guests no longer shown.
            recipients = []
            guard let core = model.core, !event.guests.isEmpty else { return }
            recipients = (try? await core.emailGuests(event: event)) ?? []
        }
    }

    /// The Mac's event panel guests (`week/panel.rs`): each name over its reply, then "Email guests" for the whole list.
    @ViewBuilder private var guests: some View {
        if !event.guests.isEmpty {
            VStack(alignment: .leading, spacing: 8) {
                Text("Guests").lagomFont(.small, .medium).foregroundStyle(Theme.secondary).accessibilityAddTraits(.isHeader)
                ForEach(event.guests, id: \.self) { guest in
                    VStack(alignment: .leading, spacing: 1) {
                        Text(guest.name ?? guest.email).lagomFont(.base).lineLimit(1).truncationMode(.middle)
                        Text(guestLine(guest)).lagomFont(.small).foregroundStyle(Theme.secondary)
                    }
                    .accessibilityElement(children: .combine)
                }
                if !recipients.isEmpty {
                    HouseButton(title: "Email guests", icon: "compose") {
                        close()
                        openMail()
                        Task { await model.newMessage(account: event.account, to: recipients, subject: event.title) }
                    }
                    .padding(.top, 4)
                }
            }
            .padding(.top, 4)
        }
    }
}

/// "Organizer · Accepted": the reply as Google reports it, in the Mac's words (`week/panel.rs` `guest_line`).
func guestLine(_ guest: EventGuest) -> String {
    if guest.organizer && guest.reply.isEmpty { return "Organizer" }
    let reply = switch guest.reply {
    case "accepted": "Accepted"
    case "declined": "Declined"
    case "tentative": "Maybe"
    default: "No reply"
    }
    return guest.organizer ? "Organizer · \(reply)" : reply
}

/// The now line across the week, desktop `current-time`: the time in the gutter, a dot on today's column.
private struct NowLine24: View {
    let days: [Date]
    let hour: CGFloat
    let gutter: CGFloat

    var body: some View {
        TimelineView(.everyMinute) { context in
            if let today = days.firstIndex(where: { Calendar.current.isDate($0, inSameDayAs: context.date) }) {
                let c = Calendar.current.dateComponents([.hour, .minute], from: context.date)
                let y = (CGFloat(c.hour ?? 0) + CGFloat(c.minute ?? 0) / 60) * hour
                GeometryReader { geo in
                    let column = (geo.size.width - gutter) / CGFloat(days.count)
                    Rectangle().fill(Theme.now).frame(height: 1.5).padding(.leading, gutter).offset(y: y)
                    Circle().fill(Theme.now).frame(width: 7, height: 7).offset(x: gutter + CGFloat(today) * column - 3, y: y - 2.75)
                    Text(context.date, format: .dateTime.hour().minute()).lagomFont(.small).monospacedDigit().foregroundStyle(Theme.accentInk)
                        .lineLimit(1).minimumScaleFactor(0.6) // "3:53 PM" must fit the gutter on one line
                        .frame(width: gutter - 4).background(Theme.now, in: RoundedRectangle(cornerRadius: 4)).offset(y: y - 9)
                }
                .allowsHitTesting(false)
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("Now, \(context.date.formatted(.dateTime.hour().minute()))")
            }
        }
    }
}
