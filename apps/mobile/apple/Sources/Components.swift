import SwiftUI

// House components after the desktop's (`main_window.rs`: `button`, `icon_button`, `sidebar_nav`,
// the list header and its All/Unread filter). Touch targets stay 44 pt; the drawn shapes keep the
// desktop's proportions.

/// A push button: bordered, or filled with the accent when `primary`. Desktop `button`.
struct HouseButtonStyle: ButtonStyle {
    var primary = false
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .lagomFont(.base, .medium)
            .foregroundStyle(primary ? Theme.accentFillInk : Theme.ink)
            .padding(.horizontal, 12)
            .frame(minHeight: 34)
            // No outline, as desktop since #168: a quiet fill marks the button.
            .background(primary ? Theme.accentFill : Theme.subtle, in: RoundedRectangle(cornerRadius: Theme.Radius.control))
            .opacity(configuration.isPressed ? 0.8 : enabled ? 1 : 0.5)
            .frame(minHeight: 44)
            .contentShape(Rectangle())
    }
}

/// A borderless glyph, desktop `icon_button`: 32 pt drawn, 44 pt to touch.
struct IconButtonStyle: ButtonStyle {
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .foregroundStyle(Theme.secondary)
            .frame(minWidth: 32, minHeight: 32)
            .background(configuration.isPressed ? Theme.ink.opacity(0.12) : .clear, in: RoundedRectangle(cornerRadius: Theme.Radius.control))
            .opacity(enabled ? 1 : 0.4)
            .frame(minWidth: 44, minHeight: 44)
            .contentShape(Rectangle())
    }
}

/// An icon and a label, as every desktop action button draws them. `iconOnly` keeps the label for VoiceOver.
struct ButtonLabel: View {
    let title: String
    let icon: String
    var primary = false
    var iconOnly = false

    /// Text buttons are text. The message actions keep their
    /// icons: they are the reading toolbar, as on the Mac.
    static let iconActions: Set = ["Reply", "Reply all", "Forward", "Later", "Done", "Move", "Move to Inbox", "Mark unread", "Mark read", "Delete", "More"]

    var body: some View {
        HStack(spacing: 6) {
            if iconOnly || Self.iconActions.contains(title) { Icon(icon).foregroundStyle(primary ? Theme.accentFillInk : Theme.secondary) }
            if !iconOnly { Text(title).lineLimit(1) }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(title)
    }
}

struct HouseButton: View {
    let title: String
    let icon: String
    var primary = false
    var iconOnly = false
    let action: () -> Void

    var body: some View {
        Button(action: action) { ButtonLabel(title: title, icon: icon, primary: primary, iconOnly: iconOnly) }
            .buttonStyle(HouseButtonStyle(primary: primary))
    }
}

/// A key without a button of its own, such as J and K in the list or ⌘1 for Today. iPadOS lists it under its title
/// while ⌘ is held. Plain letters reach it only while no text field has focus.
struct KeyCommand: View {
    let title: String
    let key: KeyEquivalent
    var modifiers: EventModifiers = []
    let action: () -> Void

    var body: some View {
        Button(title, action: action).keyboardShortcut(key, modifiers: modifiers)
            .frame(width: 0, height: 0).opacity(0).accessibilityHidden(true)
    }
}

struct IconButton: View {
    let title: String
    let icon: String
    let action: () -> Void

    var body: some View {
        Button(action: action) { Icon(icon) }
            .buttonStyle(IconButtonStyle())
            .accessibilityLabel(title)
    }
}

/// Back as the system's navigation bar draws it: a round glass button with
/// the system chevron, which also turns round in right-to-left languages.
struct BackButton: View {
    var label = "Back"
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: "chevron.backward").font(.system(size: 17, weight: .semibold))
                .frame(minWidth: 44, minHeight: 44).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .foregroundStyle(Theme.ink)
        .modifier(RailGlass())
        .accessibilityLabel(label)
    }
}

/// An action in a page's title bar: a round glass button, as Back. The main action is tinted with the accent.
struct BarButton: View {
    let title: String
    let icon: String
    var primary = false
    let action: () -> Void

    var body: some View {
        Button(action: action) { Icon(icon, label: title).frame(minWidth: 44, minHeight: 44).contentShape(Rectangle()) }
            .buttonStyle(.plain)
            .foregroundStyle(primary ? Theme.accentInk : Theme.ink)
            .modifier(RailGlass(primary: primary))
    }
}

/// The unread count on Mail in the sidebar: a quiet number, as on desktop. Numbers roll, they do not jump.
struct Badge: View {
    let count: Int
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Text("\(count)").lagomFont(.small).monospacedDigit()
            .contentTransition(.numericText(value: Double(count)))
            .animation(reduceMotion ? nil : Motion.fade, value: count)
            .foregroundStyle(Theme.secondary)
    }
}

/// Placeholder rows while the first sync runs, shaped like message rows and fading down the list (desktop
/// `loading_rows`, Android `LoadingRows`). They pulse slowly; under Reduce Motion they stay still.
struct LoadingRows: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var dim = false

    var body: some View {
        GeometryReader { geometry in
        let room = max(geometry.size.width - 49, 0)
        VStack(spacing: 0) {
            ForEach(Array([0.42, 0.3, 0.5, 0.36, 0.46].enumerated()), id: \.offset) { index, width in
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(Array([(width, 10.0), (width + 0.3, 10.0), (0.9, 8.0), (0.62, 8.0)].enumerated()), id: \.offset) { _, bar in
                        RoundedRectangle(cornerRadius: Theme.Radius.key).fill(Theme.line)
                            .frame(width: room * bar.0, height: bar.1)
                    }
                }
                .frame(maxWidth: .infinity, minHeight: 92, alignment: .leading)
                .padding(.leading, 33).padding(.trailing, 16)
                .opacity(1 - Double(index) * 0.18)
            }
        }
        }
        .opacity(dim ? 0.7 : 1)
        .onAppear {
            guard !reduceMotion else { return }
            withAnimation(.easeInOut(duration: 0.8).repeatForever(autoreverses: true)) { dim = true }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Loading mail")
    }
}

/// A spinner that appears only once a wait passes `Motion.calm`, so a quick load never flashes it.
struct CalmProgress: View {
    let label: String
    @State private var shown = false

    var body: some View {
        ProgressView().accessibilityLabel(label)
            .opacity(shown ? 1 : 0)
            .task {
                guard (try? await Task.sleep(for: Motion.calm)) != nil else { return }
                withAnimation(Motion.fade) { shown = true }
            }
    }
}

/// A list's date group: "Today", "Yesterday", "Wednesday 2 December".
struct GroupHeader: View {
    let title: String

    var body: some View {
        Text(title).lagomFont(.small).foregroundStyle(Theme.secondary)
            .padding(.horizontal, 10).frame(minHeight: 30, alignment: .bottom).padding(.bottom, 4)
            .frame(maxWidth: .infinity, alignment: .leading)
            .accessibilityAddTraits(.isHeader)
    }
}

/// Every page's title: Hauora at the subject size, the one size
/// Today, Mail, Calendar, To-do and Settings share.
struct PageTitleText: View {
    let text: String

    var body: some View {
        Text(text).font(.custom(Theme.Face.display, size: TextSize.subject.points, relativeTo: .title2)).lineLimit(1)
            .accessibilityAddTraits(.isHeader)
    }
}

/// The app bar of a page: the title at the left, its actions as round glass `BarButton`s at the right.
struct PageTitle<Trailing: View>: View {
    let title: String
    @ViewBuilder var trailing: Trailing

    var body: some View {
        HStack(spacing: 8) {
            PageTitleText(text: title)
            Spacer(minLength: 8)
            trailing
        }
        .foregroundStyle(Theme.ink)
        .frame(minHeight: 44)
    }
}

/// The desktop's empty pages: a large line icon over a quiet
/// line, and an optional action.
struct EmptyState<Action: View>: View {
    let icon: String
    let title: String
    var detail: String? = nil
    @ViewBuilder var action: Action

    var body: some View {
        VStack(spacing: 10) {
            Icon(icon, size: 36).foregroundStyle(Theme.secondary)
            Text(title).font(.custom(Theme.Face.display, size: TextSize.title.points, relativeTo: .headline)).foregroundStyle(Theme.ink)
            if let detail {
                Text(detail).lagomFont(.snippet).foregroundStyle(Theme.secondary)
            }
            action.padding(.top, 4)
        }
        .multilineTextAlignment(.center)
        .padding(32)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

extension EmptyState where Action == EmptyView {
    init(icon: String, title: String, detail: String? = nil) {
        self.init(icon: icon, title: title, detail: detail) { EmptyView() }
    }
}

/// All / Unread, the desktop list header's filter: icons and labels in a small segmented well.
struct FilterControl: View {
    @Binding var unreadOnly: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        HStack(spacing: 0) {
            segment("All", icon: "filter-all", unread: false)
            segment("Unread", icon: "unread", unread: true)
        }
        // The highlight moves in 140 ms ease-out, as the desktop selection; at once under Reduce Motion.
        .animation(reduceMotion ? nil : .easeOut(duration: 0.14), value: unreadOnly)
        .padding(2)
        .background(Theme.subtle, in: RoundedRectangle(cornerRadius: Theme.Radius.control))
    }

    private func segment(_ title: String, icon: String, unread: Bool) -> some View {
        let on = unreadOnly == unread
        return Button { unreadOnly = unread } label: {
            HStack(spacing: 6) {
                Icon(icon, size: 16).foregroundStyle(on ? Theme.ink : Theme.secondary)
                // One line: "Unread" broke in two on the folded Duo.
                Text(title).lagomFont(.small).foregroundStyle(Theme.ink).lineLimit(1).fixedSize()
            }
            .padding(.horizontal, 10).frame(minHeight: 28)
            .background(on ? Theme.raised : .clear, in: RoundedRectangle(cornerRadius: 6))
            .shadow(color: on ? .black.opacity(0.06) : .clear, radius: 1, y: 0.5)
            // A 44 pt hit target around the drawn 28 pt segment.
            .padding(.vertical, 8).contentShape(Rectangle()).padding(.vertical, -8)
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}

/// The Search field, which Mail's search button opens.
struct SearchField: View {
    @Binding var text: String

    var body: some View {
        HStack(spacing: 6) {
            Icon("search").foregroundStyle(Theme.secondary)
            TextField("Search", text: $text)
                .lagomFont(.base).foregroundStyle(Theme.ink)
                .textInputAutocapitalization(.never).autocorrectionDisabled().submitLabel(.search)
            if !text.isEmpty {
                Button { text = "" } label: { Icon("close", size: 16) }
                    .buttonStyle(IconButtonStyle()).accessibilityLabel("Clear search")
            }
        }
        .padding(.horizontal, 8).frame(minHeight: 44)
        .background(Theme.subtle, in: RoundedRectangle(cornerRadius: Theme.Radius.control))
    }
}

/// A sheet's primary action: Send, Save, Add. `systemImage` is for the system bar.
struct SheetConfirm {
    let title: String
    let systemImage: String
    var disabled = false
    let action: () -> Void
}

/// A sheet as Apple's Mail and Calendar draw one: the system bar with
/// Cancel at the leading edge and the primary action at the trailing edge, in Liquid Glass on iOS 26; the
/// content; then a footer for anything else. The Duo keeps Cancel in its rail and the action in the footer.
struct SheetScaffold<Content: View, Footer: View>: View {
    let title: String
    var cancelDisabled = false
    let cancel: () -> Void
    var confirm: SheetConfirm? = nil
    @ViewBuilder var content: Content
    @ViewBuilder var footer: Footer
    @Environment(\.railInset) private var railInset

    var body: some View {
        if railInset == 0 {
            NavigationStack {
                VStack(spacing: 0) {
                    // The last row of a scrolling sheet stops clear of the bottom edge and its rounded corners.
                    content.contentMargins(.bottom, 16, for: .scrollContent)
                    if Footer.self != EmptyView.self { footerBar }
                }
                .foregroundStyle(Theme.ink)
                .background(Theme.raised)
                .navigationTitle(title)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    // Esc and ⌘Return on an iPad keyboard, as the Mac's sheets.
                    ToolbarItem(placement: .cancellationAction) { cancelButton.disabled(cancelDisabled).keyboardShortcut(.cancelAction) }
                    if let confirm {
                        ToolbarItem(placement: .confirmationAction) {
                            confirmButton(confirm).disabled(confirm.disabled).keyboardShortcut(.return, modifiers: .command)
                        }
                    }
                }
            }
        } else {
            VStack(spacing: 0) {
                Text(title).font(.custom(Theme.Face.display, size: TextSize.base.points, relativeTo: .body)).accessibilityAddTraits(.isHeader)
                    .frame(maxWidth: .infinity, minHeight: 50, alignment: .leading).padding(.leading, 16)
                    .background(Theme.subtle)
                content
                HStack(spacing: 10) {
                    if let confirm {
                        Button(confirm.title, action: confirm.action).buttonStyle(HouseButtonStyle(primary: true)).disabled(confirm.disabled)
                    }
                    footer
                }
                .padding(.horizontal, 16).frame(minHeight: 64)
            }
            .foregroundStyle(Theme.ink)
            .background(Theme.raised)
            .railColumn(top: { RailButton(title: "Cancel", icon: "close", action: cancel).disabled(cancelDisabled) }, bottom: { EmptyView() })
        }
    }

    private var footerBar: some View {
        HStack(spacing: 10) { footer }.padding(.horizontal, 16).frame(minHeight: 64)
    }

    // iOS 26 draws the close role as a glass circle with an xmark, and the confirm role in the accent's prominent glass.
    @ViewBuilder private var cancelButton: some View {
        // Ink, as in Apple's Mail and Calendar; only the primary action takes the accent.
        if #available(iOS 26.0, *) { Button(role: .close, action: cancel).tint(Theme.ink) }
        else { Button("Cancel", role: .cancel, action: cancel) }
    }

    @ViewBuilder private func confirmButton(_ confirm: SheetConfirm) -> some View {
        if #available(iOS 26.0, *) {
            Button(role: .confirm, action: confirm.action) { Label(confirm.title, systemImage: confirm.systemImage) }
                .tint(Theme.accent)
        } else {
            Button(confirm.title, action: confirm.action).fontWeight(.semibold)
        }
    }
}

/// One labelled line in a sheet, desktop compose `field`: a quiet label, the control, a hairline under.
struct FieldRow<Content: View>: View {
    let label: String
    @ViewBuilder var content: Content
    // Grows with the label's text style, so "Subject" never clips at large Dynamic Type sizes.
    @ScaledMetric private var labelWidth: CGFloat

    /// `labelWidth` fits the sheet's longest label ("Description" needs 84).
    init(label: String, labelWidth: CGFloat = 64, @ViewBuilder content: () -> Content) {
        self.label = label
        self.content = content()
        _labelWidth = ScaledMetric(wrappedValue: labelWidth, relativeTo: .footnote)
    }

    var body: some View {
        HStack(spacing: 16) {
            Text(label).lagomFont(.small).foregroundStyle(Theme.secondary).frame(width: labelWidth, alignment: .leading)
                .accessibilityHidden(true)
            content.lagomFont(.base).frame(maxWidth: .infinity, alignment: .leading)
        }
        .frame(minHeight: 50)
        .overlay(alignment: .bottom) { Theme.line.frame(height: 1) }
    }
}

/// A FieldRow's choice: a Menu around a Picker, as Compose's From, so the value lines up with the text fields.
/// A bare menu-style Picker adds its own leading inset.
struct MenuPicker<Value: Hashable, Options: View>: View {
    let title: String
    let value: String
    @Binding var selection: Value
    @ViewBuilder var options: Options

    var body: some View {
        Menu {
            Picker(title, selection: $selection) { options }
        } label: {
            HStack(spacing: 4) {
                Text(value).lineLimit(1)
                Icon("chevron", size: 14).foregroundStyle(Theme.secondary)
            }
            .foregroundStyle(Theme.ink)
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading).contentShape(Rectangle())
        }
        .accessibilityLabel(title)
        .accessibilityValue(value)
    }
}

/// A desktop icon at the tab bar's 24 pt; the bar draws an asset at its own 16 pt size.
func tabIcon(_ name: String) -> UIImage {
    guard let icon = UIImage(named: name) else { return UIImage() }
    let side = CGSize(width: 24, height: 24)
    return UIGraphicsImageRenderer(size: side).image { _ in icon.draw(in: CGRect(origin: .zero, size: side)) }
        .withRenderingMode(.alwaysTemplate)
}

/// One sidebar line. Pages fill grey when active; mailboxes turn accent, as `sidebar_nav` and `mailbox_style`.
struct SidebarRow<Leading: View>: View {
    let title: String
    var count: Int = 0
    var badge = false
    var active = false
    var page = false
    @ViewBuilder var leading: Leading
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 8) {
                leading
                Text(title).lagomFont(.base, active && !page ? .medium : .regular).lineLimit(1)
                    .foregroundStyle(active && !page ? Theme.accent : Theme.ink)
                Spacer(minLength: 4)
                if count > 0 {
                    if badge { Badge(count: count) } else {
                        Text("\(count)").lagomFont(.small).monospacedDigit().foregroundStyle(Theme.secondary)
                    }
                }
            }
            .padding(.horizontal, 10).frame(minHeight: 44)
            .background(active && page ? Theme.selected : .clear, in: RoundedRectangle(cornerRadius: Theme.Radius.control))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(active ? .isSelected : [])
    }
}

extension SidebarRow where Leading == AnyView {
    /// A row led by a desktop icon: `selectionIcon` for the active page, accent for the open mailbox.
    init(_ title: String, icon: String, count: Int = 0, badge: Bool = false, active: Bool = false, page: Bool = false, action: @escaping () -> Void) {
        self.init(title: title, count: count, badge: badge, active: active, page: page, leading: {
            AnyView(Icon(icon).foregroundStyle(active ? (page ? Theme.selectionIcon : Theme.accent) : Theme.secondary))
        }, action: action)
    }
}

/// The desktop swipe on a mail row: the row follows the finger, the colour behind it shows the move a release
/// makes (`SwipeStage`), a light tick marks each stage, and a release short of a stage springs back.
struct StageSwipe: ViewModifier {
    let canDelete: Bool
    let enabled: Bool
    /// False on a task: right is Done, left is Delete only.
    var canLater = true
    /// The right swipe's word; "Not done" on a completed task.
    var doneTitle = "Done"
    let act: (SwipeStage) -> Void
    @State private var dx: CGFloat = 0
    @State private var width: CGFloat = 1
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        let stage = SwipeStage(dx: dx, width: width, canDelete: canDelete, canLater: canLater)
        content
            // Opaque, so the colour behind never shows through the text.
            .background(Theme.background)
            .offset(x: dx)
            .background { backdrop(stage) }
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = max($0, 1) }
            .gesture(HorizontalPan(enabled: enabled, changed: { dx = $0 }, ended: release))
            .sensoryFeedback(.impact(weight: .light), trigger: stage) { _, new in new != nil }
    }

    private func release(_ x: CGFloat) {
        guard let stage = SwipeStage(dx: x, width: width, canDelete: canDelete, canLater: canLater) else {
            withAnimation(Motion.move(reduceMotion)) { dx = 0 }
            return
        }
        // The row leaves the way it was going; the list drops it, and a refusal brings it back with the reload.
        withAnimation(Motion.move(reduceMotion)) { dx = x > 0 ? width : -width } completion: {
            act(stage)
            dx = 0
        }
    }

    private func backdrop(_ stage: SwipeStage?) -> some View {
        let right = dx > 0
        let shown = stage ?? (right ? .done : canLater ? .later : .delete)
        let (fill, icon, title): (Color, String, String) = switch shown {
        case .done: (Theme.done, "done", doneTitle)
        case .later: (Theme.later, "later", "Later")
        case .delete: (Theme.danger, "trash", "Delete")
        }
        return HStack(spacing: 8) {
            Icon(icon, size: 20)
            Text(title).lagomFont(.base, .medium)
        }
        .foregroundStyle(stage == nil ? Theme.secondary : Theme.accentInk)
        .padding(.horizontal, 20)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: right ? .leading : .trailing)
        .background(stage == nil ? Theme.subtle : fill)
        .animation(.easeOut(duration: 0.1), value: stage)
        .opacity(dx == 0 ? 0 : 1)
        .accessibilityHidden(true)
    }
}

/// A pan that starts only when the finger moves more sideways than up or down, so the list still scrolls.
struct HorizontalPan: UIGestureRecognizerRepresentable {
    let enabled: Bool
    let changed: (CGFloat) -> Void
    let ended: (CGFloat) -> Void

    func makeUIGestureRecognizer(context: Context) -> UIPanGestureRecognizer {
        let pan = UIPanGestureRecognizer()
        pan.delegate = context.coordinator
        return pan
    }

    func updateUIGestureRecognizer(_ pan: UIPanGestureRecognizer, context: Context) { pan.isEnabled = enabled }

    func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator { Coordinator() }

    func handleUIGestureRecognizerAction(_ pan: UIPanGestureRecognizer, context: Context) {
        let x = pan.translation(in: pan.view).x
        switch pan.state {
        case .changed: changed(x)
        case .ended, .cancelled, .failed: ended(pan.state == .ended ? x : 0)
        default: break
        }
    }

    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        func gestureRecognizerShouldBegin(_ gesture: UIGestureRecognizer) -> Bool {
            guard let pan = gesture as? UIPanGestureRecognizer else { return false }
            let velocity = pan.velocity(in: pan.view)
            return abs(velocity.x) > abs(velocity.y)
        }
    }
}

/// The width of a right-edge column the system gives a phone, as on the iPhone Duo, where the status bar
/// and the tab bar sit at the right. Zero elsewhere. Mail puts its New message and filter buttons there.
private struct RailInsetKey: EnvironmentKey { static let defaultValue: CGFloat = 0 }
extension EnvironmentValues {
    var railInset: CGFloat {
        get { self[RailInsetKey.self] }
        set { self[RailInsetKey.self] = newValue }
    }
    /// UIKit's minimum layout margin for this window: 16 or 20 pt on a phone, 20 on iPad. Every page's side edge.
    var pageMargin: CGFloat {
        get { self[PageMarginKey.self] }
        set { self[PageMarginKey.self] = newValue }
    }
}
private struct PageMarginKey: EnvironmentKey { static let defaultValue: CGFloat = 16 }

/// The page edges every page shares, so titles and the content under them
/// start on one line. Sides: the system's layout margin. Top: 8 pt under the safe area; on the Duo, whose status bar
/// sits in the right column and leaves no top inset, the same layout margin as the sides (HIG: content starts at the
/// safe area plus the layout margin). A first row level with the rail's clock sat too low.
struct PageEdges: ViewModifier {
    var top = true
    var sides = true
    @Environment(\.pageMargin) private var margin
    @Environment(\.railInset) private var railInset

    func body(content: Content) -> some View {
        content.padding(.horizontal, sides ? margin : 0).padding(.top, top ? (railInset > 0 ? margin : 8) : 0)
    }
}

extension View {
    /// A page's header and content edges; `top: false` for a page's later blocks, `sides: false` inside a page that has them.
    func pageEdges(top: Bool = true, sides: Bool = true) -> some View { modifier(PageEdges(top: top, sides: sides)) }

    /// Reads the system's layout margin at the root; views and sheets under it inherit it.
    func readsPageMargin() -> some View { modifier(PageMarginReader()) }
}

private struct PageMarginReader: ViewModifier {
    @State private var margin: CGFloat = 16

    func body(content: Content) -> some View {
        content.environment(\.pageMargin, margin)
            .background(SystemMargin { if margin != $0 { margin = $0 } }.allowsHitTesting(false))
    }
}

/// The window's root view controller knows the system margin; a size or idiom change lays this view out again.
private struct SystemMargin: UIViewRepresentable {
    let changed: (CGFloat) -> Void
    func makeUIView(context: Context) -> Probe { Probe(changed: changed) }
    func updateUIView(_ view: Probe, context: Context) {}

    final class Probe: UIView {
        let changed: (CGFloat) -> Void
        init(changed: @escaping (CGFloat) -> Void) { self.changed = changed; super.init(frame: .zero) }
        required init?(coder: NSCoder) { nil }
        override func didMoveToWindow() { super.didMoveToWindow(); read() }
        override func layoutSubviews() { super.layoutSubviews(); read() }
        private func read() {
            guard let margin = window?.rootViewController?.systemMinimumLayoutMargins.leading else { return }
            DispatchQueue.main.async { [changed] in changed(margin) }
        }
    }
}

/// The Duo's right column, the same on every screen: close, back and secondary actions at
/// the top under the status bar; the main action, and Delete, at the bottom. Elsewhere it draws nothing.
private struct RailColumn<Top: View, Bottom: View>: ViewModifier {
    @Environment(\.railInset) private var inset
    let top: Top
    let bottom: Bottom

    func body(content: Content) -> some View {
        content
            // Below the status bar (about 150 pt) and centred on the tab bar, which sits 6 pt in from the
            // column's centre; both measured in the Duo simulator.
            .overlay(alignment: .topTrailing) {
                if inset > 0 { top.frame(width: inset).offset(x: inset - 6).padding(.top, 168) }
            }
            .overlay(alignment: .bottomTrailing) {
                if inset > 0 { bottom.frame(width: inset).offset(x: inset - 6).padding(.bottom, 8) }
            }
    }
}

/// Reads the Duo column from this view's own safe area: the main window, and each sheet separately,
/// since a sheet that does not reach the column must keep its own buttons.
private struct DuoRail: ViewModifier {
    func body(content: Content) -> some View {
        GeometryReader { proxy in
            // A wide right inset with none on the left; a landscape iPhone has insets on both sides.
            content.environment(\.railInset, UIDevice.current.userInterfaceIdiom == .phone && proxy.safeAreaInsets.trailing > 40
                                && proxy.safeAreaInsets.leading < 20 ? proxy.safeAreaInsets.trailing : 0)
        }
    }
}

extension View {
    func duoRail() -> some View { modifier(DuoRail()) }

    func railColumn(@ViewBuilder top: () -> some View, @ViewBuilder bottom: () -> some View) -> some View {
        modifier(RailColumn(top: top(), bottom: bottom()))
    }
}

/// One round action in the right column, in the system bar's Liquid Glass; the main action is tinted with the accent.
/// Inside a `RailGroup` it draws no glass of its own: the group's capsule holds it, as Apple groups related controls.
struct RailButton: View {
    let title: String
    let icon: String
    var primary = false
    var selected = false
    let action: () -> Void
    @Environment(\.inRailGroup) private var grouped

    var body: some View {
        Button(action: action) {
            Icon(icon, label: title).frame(width: 48, height: 48).contentShape(Circle())
        }
        .buttonStyle(.plain)
        .foregroundStyle(primary ? Theme.accentInk : selected ? Theme.selectionIcon : Theme.ink)
        .background(selected && grouped ? Theme.subtle : .clear, in: Circle())
        .modifier(RailGlass(primary: primary, shape: grouped ? nil : Circle()))
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

/// Related actions in one glass capsule (Reply, Reply all, Forward, More).
struct RailGroup<Content: View>: View {
    @ViewBuilder var content: Content

    var body: some View {
        VStack(spacing: 0) { content }
            .environment(\.inRailGroup, true)
            .modifier(RailGlass(shape: Capsule()))
    }
}

private struct InRailGroupKey: EnvironmentKey { static let defaultValue = false }
extension EnvironmentValues {
    var inRailGroup: Bool {
        get { self[InRailGroupKey.self] }
        set { self[InRailGroupKey.self] = newValue }
    }
}

/// Liquid Glass on iOS 26, a material before it; nil draws nothing (a button inside a group).
struct RailGlass<S: Shape>: ViewModifier {
    var primary = false
    var shape: S?

    func body(content: Content) -> some View {
        if let shape {
            if #available(iOS 26.0, *) {
                content.glassEffect(primary ? .regular.tint(Theme.accent).interactive() : .regular.interactive(), in: shape)
            } else {
                content.background(primary ? AnyShapeStyle(Theme.accent) : AnyShapeStyle(.regularMaterial), in: shape)
            }
        } else {
            content
        }
    }
}

extension RailGlass where S == Circle {
    init(primary: Bool = false) { self.primary = primary; shape = Circle() }
}

extension SheetScaffold where Footer == EmptyView {
    init(title: String, cancelDisabled: Bool = false, cancel: @escaping () -> Void, confirm: SheetConfirm? = nil, @ViewBuilder content: () -> Content) {
        self.init(title: title, cancelDisabled: cancelDisabled, cancel: cancel, confirm: confirm, content: content, footer: { EmptyView() })
    }
}
