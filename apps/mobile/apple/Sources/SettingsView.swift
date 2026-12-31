import AuthenticationServices
import SwiftUI
import UIKit

/// The Mac's Settings page: Accounts, a row per account
/// that opens its page (Nickname, Your name, Signature, Remove account), then General and About. A page in the iPad
/// sidebar; on a phone a sheet from the mailbox menu's last item. It lists no keys: iPadOS shows them while ⌘ is held.
struct SettingsView: View {
    let model: MailModel
    let planner: PlannerModel
    /// A phone's sheet, with the sheets' Close at the top left.
    var sheet = false
    /// The account whose page is open; nil shows the list.
    @State private var open: String?
    @State private var addAccount = false
    @State private var removing: MailAccount?
    @State private var signing: MailAccount?
    @State private var naming: MailAccount?
    @State private var editingNickname = false
    @State private var newName = ""
    @State private var signingIn = false
    @State private var signInError: String?
    @Environment(\.webAuthenticationSession) private var browser
    @Environment(\.openURL) private var openURL
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        // A phone's sheet closes at the top left, as every sheet.
        if sheet { SheetScaffold(title: "Settings", cancel: { dismiss() }) { page } } else { page }
    }

    private var page: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 32) {
                if let index = model.accounts.firstIndex(where: { $0.id == open }) {
                    accountPage(model.accounts[index], color: Theme.account(index))
                } else {
                    mainPage
                }
            }
            // The system's page edges, as every page; the Mac's 600 pt column, centred on iPad.
            .pageEdges().padding(.bottom, 16)
            .frame(maxWidth: 600, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
        .background(Theme.background)
        .foregroundStyle(Theme.ink)
        // The two-finger scrub goes back a page first, as a navigation push would.
        .accessibilityAction(.escape) { if open != nil { open = nil } else if sheet { dismiss() } }
        .onChange(of: open) { _, _ in signInError = nil; AccessibilityNotification.ScreenChanged().post() }
        // A removed account's page closes.
        .onChange(of: model.accounts.map(\.id)) { _, ids in if let id = open, !ids.contains(id) { open = nil } }
        .onChange(of: model.accounts.first?.id, initial: true) { _, id in if Storage.settingsScreen == "account" && open == nil { open = id } }
        .sheet(isPresented: $addAccount) { AddAccountView(model: model).duoRail() }
        .sheet(item: $signing) { account in SignatureView(model: model, account: account).duoRail() }
        .alert(editingNickname ? "Nickname" : "Your name", isPresented: Binding(get: { naming != nil }, set: { if !$0 { naming = nil } })) {
            TextField(editingNickname ? "For example Work" : "Your name", text: $newName)
                .textContentType(editingNickname ? .nickname : .name)
            Button("Save") {
                guard let account = naming else { return }
                Task { [editingNickname, newName] in
                    if editingNickname { await model.setNickname(newName, account: account) }
                    else { await model.setName(newName, account: account) }
                }
            }
            Button("Cancel", role: .cancel) {}
        } message: { Text(editingNickname ? "Shown in lagom only." : "Shown to the people you write to.") }
    }

    @ViewBuilder private var mainPage: some View {
        if !sheet { PageTitle(title: "Settings") { EmptyView() } }
        group("Accounts", note: "The email addresses in lagom. Only you see them.") {
            ForEach(Array(model.accounts.enumerated()), id: \.element.id) { index, account in
                if index > 0 { hairline(inset: 64) }
                row(title: account.label, detail: accountKind(account), mark: Avatar(account: account, color: Theme.account(index), side: 32)) {
                    open = account.id
                }
            }
            if !model.accounts.isEmpty { hairline(inset: 16) }
            row(title: "Add account", chevron: false, tint: Theme.accent) { addAccount = true }
                .disabled(model.core == nil)
        }
        group("General") {
            // The system owns the switch on a phone; the row opens it.
            row(title: "Notifications for new mail", icon: "external") {
                if let url = URL(string: UIApplication.openNotificationSettingsURLString) { openURL(url) }
            }
        }
        group("About") {
            ForEach(Array(Self.about.enumerated()), id: \.offset) { index, item in
                if index > 0 { hairline(inset: 16) }
                row(title: item.title, value: item.value, icon: "external") { openURL(item.url) }
            }
        } footer: {
            Text("lagom \(Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "")")
                .lagomFont(.small).foregroundStyle(Theme.secondary).padding(.top, 8)
        }
    }

    /// The Mac's About rows, in its order.
    private static let about: [(title: String, value: String?, url: URL)] = [
        ("Source code", nil, URL(string: "https://github.com/alexkerber/lagom-app")!),
        ("Licence", "MIT", URL(string: "https://github.com/alexkerber/lagom-app/blob/main/LICENSE")!),
        ("Privacy", nil, URL(string: "https://lagommail.app/privacy.html")!),
        ("Support", nil, URL(string: "https://lagommail.app/support.html")!),
    ]

    @ViewBuilder private func accountPage(_ account: MailAccount, color: Color) -> some View {
        BackButton(label: "Back to Settings") { open = nil }
            .padding(.bottom, -16)
        HStack(spacing: 16) {
            Avatar(account: account, color: color, side: 48)
            VStack(alignment: .leading, spacing: 2) {
                Text(account.email).font(.custom(Theme.Face.display, size: TextSize.title.points, relativeTo: .title2))
                    .lineLimit(1).truncationMode(.middle).accessibilityAddTraits(.isHeader)
                if !account.kind.isEmpty { Text(account.kind).lagomFont(.small).foregroundStyle(Theme.secondary) }
            }
        }
        framed {
            row(title: "Nickname", detail: account.nickname ?? "Shown in lagom only.") {
                editingNickname = true
                newName = account.nickname ?? ""
                naming = account
            }
            hairline(inset: 16)
            let named = account.displayName != account.email
            row(title: "Your name", detail: named ? account.displayName : "Shown to the people you write to.") {
                editingNickname = false
                newName = named ? account.displayName : ""
                naming = account
            }
            hairline(inset: 16)
            row(title: "Signature", detail: "Added to new mail, replies and forwards.") { signing = account }
        }
        if account.canSignInAgain {
            group(nil) {
                row(title: signingIn ? "Connecting…" : "Sign in again", detail: "Use this when \(account.kind.replacingOccurrences(of: " account", with: "")) no longer accepts the saved sign-in.",
                    chevron: false) { Task { await signInAgain(account) } }
                    .disabled(signingIn)
            } footer: {
                if let signInError { Text(signInError).lagomFont(.small).foregroundStyle(Theme.danger).padding(.top, 8) }
            }
        }
        group(nil, note: nil) {
            row(title: "Remove account", chevron: false, tint: Theme.danger) { removing = account }
                .modifier(RemoveAccountDialog(model: model, removing: $removing))
        } footer: {
            Text("Removes the account and its saved mail from this \(UIDevice.current.model). Your mail stays with your provider.")
                .lagomFont(.small).foregroundStyle(Theme.secondary).padding(.top, 8)
        }
    }

    private func signInAgain(_ account: MailAccount) async {
        // The Calendar grant's flag: it holds back the foreground sync, which would report the old token.
        guard !signingIn, !model.grantingCalendar else { return }
        signingIn = true
        model.grantingCalendar = true
        signInError = nil
        defer { signingIn = false; model.grantingCalendar = false }
        do {
            // Also after a closed page: the flag held back the foreground sync.
            await planner.syncAfterSignIn(try await model.signInAgain(account.id, browser: browser), mail: model)
        } catch {
            if open == account.id { signInError = error.localizedDescription }
            Task { await model.sync() }
        }
    }

    /// A titled group: a mono label, an optional line, then its rows in one hairline frame.
    private func group(_ title: String?, note: String? = nil, @ViewBuilder content: () -> some View,
                       @ViewBuilder footer: () -> some View = { EmptyView() }) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            if let title { MonoLabel(text: title).padding(.bottom, note == nil ? 8 : 4) }
            if let note { Text(note).lagomFont(.small).foregroundStyle(Theme.secondary).padding(.bottom, 12) }
            framed(content)
            footer()
        }
    }

    /// Rows in one hairline frame, like the intro's "Choose your mail" list.
    private func framed(@ViewBuilder _ content: () -> some View) -> some View {
        VStack(spacing: 0) { content() }
            .overlay { RoundedRectangle(cornerRadius: Theme.Radius.control).strokeBorder(Theme.line) }
            .clipShape(.rect(cornerRadius: Theme.Radius.control))
    }

    private func hairline(inset: CGFloat) -> some View { Rectangle().fill(Theme.line).frame(height: 1).padding(.leading, inset) }

    /// One row: an optional mark, the title over an optional quiet line, a value, then a chevron or an icon.
    private func row<Mark: View>(title: String, detail: String? = nil, value: String? = nil, mark: Mark? = Optional<EmptyView>.none,
                     chevron: Bool = true, icon: String? = nil, tint: Color = Theme.ink, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 16) {
                if let mark { mark.frame(width: 32).accessibilityHidden(true) }
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).lagomFont(.body, .medium).foregroundStyle(tint).lineLimit(1).truncationMode(.middle)
                    if let detail { Text(detail).lagomFont(.small).foregroundStyle(Theme.secondary).lineLimit(2) }
                }
                Spacer(minLength: 8)
                if let value { Text(value).lagomFont(.base).foregroundStyle(Theme.secondary) }
                if let icon { Icon(icon, size: 14).foregroundStyle(Theme.secondary) }
                else if chevron { Icon("chevron-right", size: 14).foregroundStyle(Theme.secondary) }
            }
            .padding(.horizontal, 16).padding(.vertical, 8).frame(maxWidth: .infinity, minHeight: mark == nil && detail == nil ? 48 : 56)
            .contentShape(Rectangle())
        }
        .buttonStyle(RowStyle())
    }
}

/// The Mac's account mark: the initial in the account's colour on a tint of it.
private struct Avatar: View {
    let account: MailAccount
    let color: Color
    let side: CGFloat

    var body: some View {
        Text(account.label.first { $0.isLetter || $0.isNumber }.map { String($0).uppercased() } ?? "")
            .font(.custom(Theme.Face.display, size: side * 0.42, relativeTo: .body))
            .foregroundStyle(color)
            .frame(width: side, height: side)
            .background(color.opacity(0.18), in: .circle)
            .accessibilityHidden(true)
    }
}

/// The Mac's words: the question names the account, Keep is the way out. Settings and the iPad sidebar ask the same.
struct RemoveAccountDialog: ViewModifier {
    let model: MailModel
    @Binding var removing: MailAccount?
    /// The words for one account; the question waits for them, so Remove never shows a stale or early note.
    @State private var note: (account: String, text: String)?

    func body(content: Content) -> some View {
        content.confirmationDialog(removing.map { "Remove \($0.email) from lagom?" } ?? "",
                                   isPresented: Binding(get: { removing != nil && note?.account == removing?.id },
                                                        set: { if !$0 { removing = nil } }),
                                   titleVisibility: .visible, presenting: removing) { account in
            Button("Remove", role: .destructive) { Task { await model.remove(account) }; removing = nil }
            Button("Keep", role: .cancel) { removing = nil }
        } message: { _ in Text(note?.text ?? "") }
        .task(id: removing?.id) {
            note = nil
            guard let removing else { return }
            let text = await model.removalNote(removing)
            // A lookup for an account the user left must not land on the next one.
            if !Task.isCancelled { note = (removing.id, text) }
        }
    }
}
