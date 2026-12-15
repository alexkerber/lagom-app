import Foundation
import Observation
import UniformTypeIdentifiers

/// The mailboxes in the order of every lagom app, desktop's first.
enum MailboxChoice: String, CaseIterable, Identifiable {
    case inbox = "Inbox", later = "Later", sent = "Sent", done = "Done", drafts = "Drafts", trash = "Trash"
    var id: String { rawValue }
    var mailbox: Mailbox {
        switch self {
        case .inbox: .inbox
        case .later: .later
        case .done: .done
        case .sent: .sent
        case .trash: .trash
        case .drafts: .inbox
        }
    }
    /// The desktop icon, `apps/desktop/assets/icons`.
    var icon: String {
        switch self {
        case .inbox: "inbox"
        case .later: "later"
        case .sent: "sent"
        case .done: "done"
        case .trash: "trash"
        case .drafts: "compose"
        }
    }
    /// The empty list. Later and Done fill from your own actions, not a refresh, so each says what lands there.
    /// Same words on Android.
    var empty: (title: String, detail: String?) {
        switch self {
        case .inbox: ("Nothing left.", "Not too much. Not too little. Just right.")
        case .later: ("Nothing waiting.", "Mail you put off waits here.")
        case .sent: ("Nothing sent.", "Mail you send lands here.")
        case .done: ("Nothing done yet.", "Mail you mark Done lands here.")
        case .drafts: ("No drafts.", "Mail you close before you send it waits here.")
        case .trash: ("Trash is empty.", "Deleted mail lands here.")
        }
    }
}

func draftMessageID(email: String) -> String {
    let domain = email.lastIndex(of: "@").map { String(email[email.index(after: $0)...]) } ?? "localhost"
    return "<\(UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased())@\(domain)>"
}

func safeAttachmentName(_ filename: String) -> String {
    let component = filename.replacingOccurrences(of: "\\", with: "/").components(separatedBy: "/").last ?? ""
    let clean = String(String.UnicodeScalarView(component.unicodeScalars.filter { !CharacterSet.controlCharacters.contains($0) }))
    let name = String(clean.trimmingCharacters(in: .whitespacesAndNewlines).prefix(120)).trimmingCharacters(in: .whitespacesAndNewlines)
    return name.isEmpty || name == "." || name == ".." ? "attachment" : name
}

/// Total size above which compose shows a one-line warning; many servers refuse mail near 25 MB.
let attachmentWarningBytes = 20 * 1024 * 1024

/// Reads a picked file; callers run it off the main thread. Files app URLs are security scoped.
// shortcut: reads the whole file into memory with no cap, add a hard limit if people pick very large videos.
func readAttachment(_ url: URL) throws -> SendAttachment {
    let scoped = url.startAccessingSecurityScopedResource()
    defer { if scoped { url.stopAccessingSecurityScopedResource() } }
    let data = try Data(contentsOf: url)
    let mime = UTType(filenameExtension: url.pathExtension)?.preferredMIMEType ?? "application/octet-stream"
    return SendAttachment(filename: safeAttachmentName(url.lastPathComponent), mimeType: mime, data: data)
}

// Same boundaries as core split_recipients; desktop keeps the unfinished token in its input.
func recipientToken(_ value: String, replacingWith recipient: String? = nil) -> String {
    var quoted = false, escaped = false, angle = false
    var comments = 0
    var start = value.startIndex
    for at in value.indices {
        let c = value[at]
        if escaped { escaped = false; continue }
        switch c {
        case "\\" where quoted || comments > 0: escaped = true
        case "\"" where comments == 0: quoted.toggle()
        case "(" where !quoted: comments += 1
        case ")" where !quoted: comments = max(0, comments - 1)
        case "<" where !quoted && comments == 0: angle = true
        case ">" where !quoted && comments == 0: angle = false
        case ",", ";", "\n", "\r", "\r\n":
            if !quoted && !angle && comments == 0 { start = value.index(after: at) }
        default: break
        }
    }
    while start < value.endIndex && value[start].isWhitespace { start = value.index(after: start) }
    if let recipient { return String(value[..<start]) + recipient + ", " }
    return value[start...].trimmingCharacters(in: .whitespacesAndNewlines)
}

struct ComposeDraft: Identifiable, Equatable {
    let id = UUID()
    var messageID: String
    var account: String
    var to = ""
    var cc = ""
    /// Only a mailto link or a saved draft fills Bcc, and then the field shows, as on desktop.
    var bcc = ""
    var showBcc = false
    var subject = ""
    var body = ""
    /// The body a new message starts with, the signature: unchanged, it is not worth a draft.
    var startBody = ""
    var replyTo: Int64?
    var attachments: [SendAttachment] = []
    /// An HTML original, shown read-only under the editor and sent after the body. Nil once removed.
    var quoted: QuotedMail?
    var title = "New message"
    var restored = false
    var isReply = false
    var hasContent: Bool { !to.isEmpty || !cc.isEmpty || !bcc.isEmpty || !subject.isEmpty || body != startBody || !attachments.isEmpty }
    var attachmentsTooLarge: Bool { attachments.reduce(0) { $0 + $1.data.count } > attachmentWarningBytes }

    init(account: String, email: String = "") { self.account = account; messageID = draftMessageID(email: email) }
    init(reply: ReplyDraft, kind: ComposeKind = .reply, email: String = "") {
        messageID = draftMessageID(email: email)
        account = reply.account
        to = reply.to
        cc = reply.cc
        subject = reply.subject
        body = reply.body
        replyTo = reply.replyTo
        isReply = reply.replyTo != nil
        attachments = reply.attachments
        quoted = reply.quoted
        switch kind {
        case .reply: title = "Reply"
        case .replyAll: title = "Reply all"
        case .forward: title = "Forward"
        }
    }

    init(saved: LocalDraft) {
        messageID = saved.id
        account = saved.account
        to = saved.to; cc = saved.cc; bcc = saved.bcc; subject = saved.subject; body = saved.body
        showBcc = !bcc.isEmpty
        attachments = saved.attachments
        quoted = saved.quoted
        restored = true
        isReply = saved.inReplyTo != nil || !saved.references.isEmpty
        title = isReply ? "Reply" : "Draft"
    }

    /// A mailto link's message, above the signature. Its Bcc shows in its own field, so a link never adds a hidden recipient unseen.
    init(mailto: Mailto, account: String, email: String = "", signature: String = "") {
        self.init(account: account, email: email)
        to = mailto.to.joined(separator: ", ")
        cc = mailto.cc.joined(separator: ", ")
        bcc = mailto.bcc.joined(separator: ", ")
        showBcc = !bcc.isEmpty
        subject = mailto.subject
        body = mailto.body + signature
        startBody = signature
    }

    func save(using core: LagomCore) async throws -> DraftRow {
        try await core.saveDraft(id: messageID, accountId: account, to: to, cc: cc, bcc: bcc, subject: subject,
                                 body: body, replyTo: replyTo, attachments: attachments, quoted: quoted)
    }

    func enqueue(using core: LagomCore) async throws {
        _ = try await save(using: core)
        _ = try await core.sendDraft(id: messageID)
    }
}

struct MailTarget: Equatable {
    let account: String
    let message: Int64
}

struct MailNotice: Equatable {
    let target: MailTarget
    let title: String
    let body: String
}

func mailNotices(_ rows: [MailRow]) -> [MailNotice] {
    Dictionary(grouping: rows, by: \.account).sorted { $0.key < $1.key }.compactMap { account, rows in
        let newest = rows.sorted { $0.dateUnix == $1.dateUnix ? $0.id > $1.id : $0.dateUnix > $1.dateUnix }
        guard let first = newest.first else { return nil }
        return MailNotice(target: MailTarget(account: account, message: first.id),
                          title: rows.count == 1 ? (first.senderName.isEmpty ? first.senderAddress : first.senderName) : "\(rows.count) new messages",
                          body: rows.count == 1 ? first.subject : newest.prefix(3).map(\.subject).joined(separator: "\n"))
    }
}

@MainActor @Observable
final class MailModel: SyncProgress {
    let attachmentDirectory: URL
    var attachmentURL: URL?
    private(set) var downloadingAttachments: Set<String> = []

    @ObservationIgnored private let sendDelay: @Sendable () async throws -> Void
    /// The app sets this to hold a background task; it returns the release. Tests run without UIKit.
    @ObservationIgnored var keepAlive: @MainActor () -> @MainActor () -> Void = { {} }
    /// The app sets this to enter or leave the review demo: it replaces this model with one on the other store.
    @ObservationIgnored var setReview: @MainActor (Bool) -> Void = { _ in }
    /// Whether this model's store is the demo. Fixed for its life, so what it still runs after the app has moved
    /// to the other store stays in its own mode.
    let demo = Storage.demo

    init(sendDelay: @escaping @Sendable () async throws -> Void = { try await Task.sleep(for: .seconds(5)) }, attachmentDirectory: URL = URL.cachesDirectory.appendingPathComponent("attachments", isDirectory: true)) {
        self.attachmentDirectory = attachmentDirectory
        self.sendDelay = sendDelay
    }

    func openAttachment(messageID: Int64, part: MailAttachment) async {
        guard let core else { return }
        let key = "\(messageID):\(part.section)"
        guard downloadingAttachments.insert(key).inserted else { return }
        defer { downloadingAttachments.remove(key) }
        let selection = selectionRevision
        do {
            let data = try await core.attachment(messageId: messageID, section: part.section)
            let url = attachmentDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
                .appendingPathComponent(safeAttachmentName(part.filename))
            try await Task.detached {
                try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
                try data.write(to: url, options: .atomic)
            }.value
            guard selection == selectionRevision, !Task.isCancelled else { return }
            attachmentURL = url
        } catch { if selection == selectionRevision && !Task.isCancelled { self.error = error.localizedDescription } }
    }

    var core: LagomCore?
    var accounts: [MailAccount] = []
    var rows: [MailRow] = []
    var failures: [SendFailure] = []
    var drafts: [DraftRow] = []
    var savedDraftIDs: Set<String> = []
    private(set) var notificationRevision = 0
    var notificationTarget: MailTarget?
    var accountID: String?
    /// Choosing a mailbox, even the one under an open folder, leaves the folder.
    var mailbox: MailboxChoice = .inbox { didSet { if folder != nil { folder = nil } } }
    /// A server folder from `folders`; while set, the list shows it instead of `mailbox`.
    var folder: MailFolder?
    /// Every account's own folders: desktop's folder group and its "Move to" targets.
    var folders: [MailFolder] = []
    private(set) var emptyingTrash = false
    var searchText = ""
    /// The query the search runs: blank text searches nothing and lists the mailbox.
    var searchQuery: String { searchText.trimmingCharacters(in: .whitespacesAndNewlines) }
    var remoteImagesIDs: Set<Int64> = []
    var messages: [MailMessage] = []
    var expandedIDs: Set<Int64> = []
    var inlineRevision = 0
    private var selectionRevision = 0
    var selectedID: Int64?
    /// The messages of the rows chosen for a batch action; nil while the list is not choosing. Message ids, not row
    /// ids, so a conversation stays chosen when a new reply changes its row.
    var chosen: Set<Int64>?
    func isChosen(_ row: MailRow) -> Bool { chosen.map { !$0.isDisjoint(with: row.messageIds) } ?? false }
    func toggleChosen(_ row: MailRow) {
        guard let picked = chosen else { return }
        chosen = isChosen(row) ? picked.subtracting(row.messageIds) : picked.union(row.messageIds)
    }
    var message: MailMessage?
    var error: String?
    var notice: String?
    /// The reading view's "Unsubscribe from …" line: the run in progress, and what finished this session.
    private(set) var unsubscribingID: Int64?
    private(set) var unsubscribedIDs: Set<Int64> = []
    private(set) var undoSendID: String?
    private var sendRevision = 0
    /// What the last Done, Later or Delete changed, while its notice offers Undo.
    private(set) var undoChanges: [MailChange] = []
    private var undoRevision = 0
    var composeDraft: ComposeDraft? {
        didSet {
            guard !endingCompose, !composeBusy, oldValue != composeDraft else { return }
            autosaveTask?.cancel()
            if let draft = composeDraft {
                guard draft.hasContent || oldValue?.hasContent == true || savedDraftIDs.contains(draft.messageID) else { return }
                autosaveTask = Task { [weak self] in
                    do { try await Task.sleep(for: .milliseconds(500)) } catch { return }
                    guard !Task.isCancelled else { return }
                    await self?.keep(draft)
                }
            } else if let draft = oldValue {
                // Interactive sheet dismissal must flush its final edit, even before the debounce fires.
                composeDisappeared(draft)
            }
        }
    }
    var composeBusy = false
    private var draftRevision = 0
    private var finishedDraftIDs: Set<String> = []
    private var endingCompose = false
    @ObservationIgnored private var autosaveTask: Task<Void, Never>?
    @ObservationIgnored private var draftWrite: Task<Void, Error>?
    var preparingCompose = false
    var syncing = false
    /// True once a sync with an account has ended, well or not, and false again when no account is left;
    /// until then an empty list is not yet known to be empty.
    private(set) var synced = Storage.demo
    /// Demo: rows Done, Later, Delete or Move took. The fixture store has no server, so they leave in memory only.
    private var demoHidden: Set<Int64> = []
    // Like the desktop: unknown until the first sync ends.
    private(set) var syncState: SyncState = Storage.demo ? .synced(at: Int64(Date().timeIntervalSince1970)) : .syncing
    private var actingIDs: Set<Int64> = []
    private var readingIDs: Set<Int64> = []
    /// A batch Mark read or unread, until its reload shows the new flags.
    private var markingRows = false
    private(set) var creatingFolder = false
    private var importingInbox = false
    var folderActionsBusy: Bool { working || (syncing && importingInbox) }
    var working: Bool { !actingIDs.isEmpty || !readingIDs.isEmpty || markingRows || emptyingTrash || creatingFolder }
    var hasMore = false
    private var revision = 0
    private var accountsRevision = 0
    private var syncAgain = false
    private var foreground = true
    @ObservationIgnored private var wakeTask: Task<Void, Never>?

    deinit { wakeTask?.cancel(); autosaveTask?.cancel() }

    static func openCore() async throws -> LagomCore {
        let directory = try Storage.directory()
        // Token refresh in every sync needs the client IDs, also in a background wake. Later calls change nothing.
        let info = Bundle.main.infoDictionary
        configureSignIn(appId: Bundle.main.bundleIdentifier ?? "", googleClientId: info?["LagomGoogleClientID"] as? String ?? "",
            microsoftClientId: info?["LagomMicrosoftClientID"] as? String ?? "")
        #if os(iOS)
        // Cached mail stays encrypted while locked (unless open) and out of backups. New files inherit the directory's class.
        let files = FileManager.default
        try files.createDirectory(at: directory, withIntermediateDirectories: true)
        for item in [directory] + ((try? files.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)) ?? []) {
            try files.setAttributes([.protectionKey: FileProtectionType.completeUnlessOpen], ofItemAtPath: item.path)
        }
        var backup = URLResourceValues()
        backup.isExcludedFromBackup = true
        var excluded = directory
        try excluded.setResourceValues(backup)
        #endif
        return try await Task.detached { try LagomCore.open(dataDir: directory.path) }.value
    }

    func start() async {
        guard core == nil else { return }
        do {
            // Best effort: a stale cache must never block opening mail.
            try? FileManager.default.removeItem(at: attachmentDirectory)
            let core = try await Self.openCore()
            // The accounts come first, so an open store never shows the intro to someone with mail.
            accounts = try await core.accounts()
            self.core = core
            await reload()
            await sync()
        } catch {
            // A demo store that will not open must not hold the next launch too: that one opens the real store.
            if demo { Storage.review = false }
            self.error = error.localizedDescription
        }
    }

    func reload(more: Bool = false) async {
        guard let core, !Task.isCancelled else { return }
        revision += 1
        let request = revision
        let offset = more ? UInt32(rows.count) : 0
        let account = accountID
        let draftsOnly = mailbox == .drafts && folder == nil
        let mailbox = mailbox.mailbox
        let folder = folder?.id
        let query = searchQuery
        do {
            let due = try await core.nextSnooze()
            let accountsRequest = accountsRevision
            let accounts = try await core.accounts()
            if accounts.isEmpty { synced = false }
            // Every account's: the sidebar lists them all, and opening one narrows the account.
            let folders = try await core.folders(accountId: nil)
            // The folder went from the server, or belongs to another account: the scope change reloads.
            if let folder, !folders.contains(where: { $0.id == folder && (account == nil || $0.account == account) }) {
                guard request == revision else { return }
                self.folders = folders
                self.folder = nil
                return
            }
            var page: [MailRow] = []
            let count = more ? 100 : max(100, rows.count)
            var hasMore = false
            repeat {
                try Task.checkCancellation()
                let at = offset + UInt32(page.count)
                let batch: [MailRow]
                if draftsOnly { batch = [] }
                else if !query.isEmpty { batch = try await core.search(accountId: account, query: query, limit: 100, offset: at) }
                else if let folder { batch = try await core.folderMail(folderId: folder, limit: 100, offset: at) }
                else { batch = try await core.mailbox(accountId: account, mailbox: mailbox, limit: 100, offset: at) }
                page += batch
                hasMore = batch.count == 100
            } while hasMore && page.count < count
            let failures = try await core.sendFailures()
            guard request == revision, !Task.isCancelled else { return }
            // A name saved during this reload wins over the list read before it.
            self.accounts = accountsRequest == accountsRevision ? accounts
                : accounts.map { new in self.accounts.first { $0.id == new.id } ?? new }
            self.folders = folders
            self.failures = failures
            let shown = page.filter { !$0.messageIds.contains(where: demoHidden.contains) }
            rows = more ? rows + shown.filter { next in !rows.contains { $0.id == next.id } } : shown
            self.hasMore = hasMore
            wake(at: due)
            await openPendingMailto()
        } catch { if request == revision && !Task.isCancelled { self.error = error.localizedDescription } }
        let draftRequest = draftRevision
        do {
            let drafts = try await core.localDrafts()
            guard request == revision, draftRequest == draftRevision, !Task.isCancelled else { return }
            self.drafts = drafts
            savedDraftIDs.formUnion(drafts.map(\.id))
        } catch { if request == revision && !Task.isCancelled { self.error = error.localizedDescription } }
    }

    private func wake(at due: Int64?) {
        wakeTask?.cancel()
        wakeTask = nil
        guard foreground, let due else { return }
        wakeTask = Task { [weak self] in
            do { try await Task.sleep(for: .seconds(max(0, Double(due) - Date().timeIntervalSince1970))) }
            catch { return }
            guard !Task.isCancelled else { return }
            await self?.reload()
        }
    }

    var grantingCalendar = false

    func setForeground(_ active: Bool) async {
        foreground = active
        wakeTask?.cancel()
        wakeTask = nil
        if !active, let draft = composeDraft { await keep(draft) }
        if active {
            await reload()
            // The consent callback starts its own mail sync.
            if !grantingCalendar { await sync() }
        }
    }

    /// A mailto link waits for the store and the accounts; `reload` opens it.
    private(set) var pendingMailto: Mailto?
    func openMailto(_ url: String) async {
        guard let mail = parseMailto(url: url) else { error = "lagom could not read this mail link."; return }
        pendingMailto = mail
        await reload()
    }

    private func openPendingMailto() async {
        guard let mail = pendingMailto, !composeBusy, !preparingCompose else { return }
        pendingMailto = nil
        guard let account = accountID ?? accounts.first?.id else { error = "Add an account, then open the link again."; return }
        // An open message goes to Drafts first; a failed save keeps it open, never replaced.
        do { try await closeCompose(discard: false) } catch { self.error = error.localizedDescription; return }
        guard composeDraft == nil, let core else { return }
        do {
            let signature = try await core.newMailBody(accountId: account)
            guard composeDraft == nil else { return }
            composeDraft = ComposeDraft(mailto: mail, account: account, email: accounts.first { $0.id == account }?.email ?? "", signature: signature)
        } catch { self.error = error.localizedDescription }
    }

    /// A new message from the account, starting with its signature; Calendar's "Email guests" fills To and Subject.
    func newMessage(account: String, to: [String] = [], subject: String = "") async {
        guard let core, composeDraft == nil, !preparingCompose else { return }
        preparingCompose = true
        defer { preparingCompose = false }
        do {
            var draft = ComposeDraft(account: account, email: accounts.first { $0.id == account }?.email ?? "")
            (draft.to, draft.subject) = (to.joined(separator: ", "), subject)
            draft.body = try await core.newMailBody(accountId: account)
            draft.startBody = draft.body
            guard composeDraft == nil else { return }
            composeDraft = draft
        } catch { self.error = error.localizedDescription }
    }

    func openNotification(_ target: MailTarget) {
        composeDraft = nil
        notificationTarget = target
        notificationRevision += 1
        accountID = target.account
        mailbox = .inbox
        searchText = ""
    }

    func changeScope() async {
        selectionRevision += 1
        remoteImagesIDs = []
        messages = []
        expandedIDs = []
        hasMore = false
        selectedID = nil
        chosen = nil
        message = nil
        rows = []
        await reload()
        // Store screenshots: `-LagomDemoOpen` opens the newest message of the demo store (DEBUG only, as the demo).
        if demo, ProcessInfo.processInfo.arguments.contains("-LagomDemoOpen"), !Task.isCancelled { selectedID = rows.first?.id }
        guard !Task.isCancelled, core != nil, let target = notificationTarget,
              target.account == accountID, mailbox == .inbox, folder == nil, searchText.isEmpty else { return }
        notificationTarget = nil
        selectedID = target.message
    }

    func select(_ id: Int64?) async {
        selectionRevision += 1
        let request = selectionRevision
        remoteImagesIDs = []
        messages = []
        expandedIDs = []
        inlineRevision = 0
        message = nil
        guard let core, let id else { return }
        do {
            let loaded = try await core.conversation(messageId: id)
            guard selectedID == id, request == selectionRevision else { return }
            messages = loaded
            message = loaded.first { $0.row.id == id } ?? loaded.last
            expandedIDs = Set(loaded.filter { $0.row.id == id || $0.row.unread || $0.row.id == loaded.last?.row.id }.map { $0.row.id })
            let open = loaded.filter { expandedIDs.contains($0.row.id) }
            // The core runs one network call at a time: flags first, so a slow body never holds them back.
            for item in open where item.row.unread {
                guard request == selectionRevision else { return }
                await setRead(id: item.row.id, read: true)
            }
            for item in open {
                guard request == selectionRevision else { return }
                await loadInline(id: item.row.id, request: request)
            }
        } catch { if selectedID == id, request == selectionRevision { self.error = error.localizedDescription } }
    }

    /// Loads inline images, and for mail without HTML the body sync left out (over 4 MiB, or synced
    /// before HTML parts were kept). The core fetches either at most once per message.
    private func loadInline(id: Int64, request: Int) async {
        // Demo rows have no server: a body fetch would only raise a keychain error.
        guard let core, let item = messages.first(where: { $0.row.id == id }), item.htmlBody != nil || !demo else { return }
        do {
            try await core.loadInline(id: id)
            guard request == selectionRevision else { return }
            inlineRevision += 1
            guard item.htmlBody == nil else { return }
            let updated = try await core.message(id: id)
            guard request == selectionRevision, updated.htmlBody != nil || updated.textBody != item.textBody else { return }
            messages = messages.map { $0.row.id == id ? updated : $0 }
            if message?.row.id == id { message = updated }
            // The list snippet changed with the body.
            await reload()
        } catch {
            guard request == selectionRevision else { return }
            self.error = item.htmlBody == nil ? "Could not download this message: \(error.localizedDescription)" : error.localizedDescription
        }
    }

    func loadRemoteImages(id: Int64) {
        guard messages.contains(where: { $0.row.id == id }) else { return }
        remoteImagesIDs.insert(id)
    }

    func toggleMessage(_ id: Int64) async {
        guard let item = messages.first(where: { $0.row.id == id }) else { return }
        if expandedIDs.remove(id) != nil { return }
        expandedIDs.insert(id)
        let request = selectionRevision
        async let inline: Void = loadInline(id: id, request: request)
        if item.row.unread { await setRead(id: id, read: true) }
        await inline
    }

    func setRead(row: MailRow) async {
        for id in row.messageIds { await setRead(id: id, read: row.unread) }
    }

    /// Mark read or unread for several rows: only the rows whose flag changes, one reload at the end.
    /// The rows stay chosen, as on desktop, so a second tap turns them back.
    func setRead(rows picked: [MailRow], read: Bool) async {
        guard core != nil, !demo, !working else { return }
        markingRows = true
        defer { markingRows = false }
        for id in picked.filter({ $0.unread == read }).flatMap(\.messageIds) { await setRead(id: id, read: read, reload: false) }
        await reload()
    }

    func setRead(id: Int64, read: Bool, reload again: Bool = true) async {
        // Demo accounts have no server or password; opening an unread message must not raise a keychain error.
        guard let core, !demo, !actingIDs.contains(id), !readingIDs.contains(id) else { return }
        readingIDs.insert(id)
        defer { readingIDs.remove(id) }
        do {
            try await core.markRead(id: id, read: read)
            if messages.contains(where: { $0.row.id == id }) {
                let request = selectionRevision
                let updated = try await core.message(id: id)
                if request == selectionRevision {
                    messages = messages.map { $0.row.id == id ? updated : $0 }
                    if message?.row.id == id { message = updated }
                }
            }
        } catch { self.error = error.localizedDescription }
        if again { await reload() }
    }

    @ObservationIgnored var onPlannerError: ((String) -> Void)?
    nonisolated func plannerFailed(reason: String) {
        Task { @MainActor in onPlannerError?(reason) }
    }

    nonisolated func inboxSynced(complete: Bool) {
        // Inbox checkpoints must reach the main queue in order. Planner errors can arrive independently.
        DispatchQueue.main.async { [self] in
            guard syncing else { return }
            importingInbox = !complete
            Task { await reload() }
        }
    }

    func sync(mailOnlyFor grantedAccount: String? = nil) async {
        guard let core, !demo else { return }
        if syncing { syncAgain = true; return }
        importingInbox = false
        syncing = true
        // A sync before the first account says nothing about that account's list.
        defer { syncing = false; if !accounts.isEmpty { synced = true } }
        var mailOnly = grantedAccount
        repeat {
            syncAgain = false
            do {
                if let account = mailOnly {
                    try await core.syncMailWithProgress(accountId: account, progress: self)
                } else {
                    try await core.syncAllWithProgress(progress: self)
                }
                syncState = .synced(at: Int64(Date().timeIntervalSince1970))
            } catch {
                syncState = .failed
                self.error = error.localizedDescription
            }
            await reload()
            if mailOnly != nil && accounts.count > 1 { syncAgain = true }
            mailOnly = nil
        } while syncAgain
    }

    /// Only after the person confirmed. A web page is the view's to open; the core never fetches it.
    func unsubscribe(id: Int64) async {
        guard let core, unsubscribingID == nil else { return }
        unsubscribingID = id
        defer { unsubscribingID = nil }
        do {
            try await core.unsubscribe(messageId: id)
            unsubscribedIDs.insert(id)
        } catch { self.error = error.localizedDescription }
    }

    func act(_ action: MailAction, id: Int64, until: Int64? = nil) async {
        await act(action, groups: [rows.first { $0.messageIds.contains(id) }?.messageIds ?? [id]], until: until)
    }

    /// Done, Later, Delete or Move for every chosen row: one notice and one Undo, as on desktop. One core call per
    /// account, so a refusal in one account keeps the Undo of the others; a folder belongs to one account, so Move
    /// needs rows of one.
    func act(_ action: MailAction, rows picked: [MailRow], until: Int64? = nil) async {
        guard core != nil, !folderActionsBusy, !picked.isEmpty else { return }
        chosen = nil
        let accounts = Dictionary(grouping: picked, by: \.account).sorted { $0.key < $1.key }
        await act(action, groups: accounts.map { $0.value.flatMap(\.messageIds) }, until: until)
    }

    private func act(_ action: MailAction, groups: [[Int64]], until: Int64?) async {
        guard let core, !folderActionsBusy else { return }
        actingIDs = Set(groups.joined())
        defer { actingIDs = [] }
        var changes: [MailChange] = []
        var moved: Set<Int64> = []
        for ids in groups {
            do {
                if demo {
                    // The row leaves in memory, and Undo brings it back, as the desktop demo does.
                    demoHidden.formUnion(ids)
                    changes += ids.map { MailChange(id: $0, account: "", headerId: "", fromFolder: 0, toFolder: 0, snoozedUntil: nil) }
                } else { switch action {
                case .done: changes += try await core.done(ids: ids)
                case .later: changes += try await core.later(ids: ids, untilUnix: until ?? core.laterChoices()[1].untilUnix)
                case .delete: changes += try await core.delete(ids: ids)
                case .move(let folder): changes += try await core.moveToFolder(ids: ids, folderId: folder.id)
                } }
                moved.formUnion(ids)
            } catch { self.error = error.localizedDescription }
        }
        if let open = selectedID, moved.contains(open) { selectedID = nil; message = nil; messages = []; expandedIDs = []; remoteImagesIDs = [] }
        offerUndo(changes, notice: action.notice)
        await reload()
    }

    /// The newest action owns the notice, so its Undo replaces an older one, also Undo send.
    private func offerUndo(_ changes: [MailChange], notice: String) {
        guard !changes.isEmpty else { return }
        sendRevision += 1
        undoSendID = nil
        undoChanges = changes
        self.notice = notice
        undoRevision += 1
        let revision = undoRevision
        // The same 5 s window as Undo send.
        let delay = sendDelay
        Task { [weak self] in
            do { try await delay() } catch { return }
            guard let self, self.undoRevision == revision else { return }
            self.undoChanges = []
            self.notice = nil
        }
    }

    /// Opens a folder of its account, as desktop's folder group does.
    func open(_ folder: MailFolder) {
        // Under a folder the mailbox is Inbox, so Drafts and Trash rules never apply to it.
        mailbox = .inbox
        accountID = folder.account
        searchText = ""
        self.folder = folder
    }

    /// The folders a message of `account` can move to: its account's, without the open one.
    /// Search covers the whole account, so there the open folder is a target too.
    func moveTargets(account: String) -> [MailFolder] {
        folders.filter { $0.account == account && ($0.id != folder?.id || !searchText.isEmpty) }
    }

    /// Desktop's "New folder" in `account`. Core checks the name as desktop does; a refusal shows its words.
    /// Busy until it returns, so Move to's move into the new folder runs next, before any other action.
    func createFolder(_ name: String, account: String) async -> MailFolder? {
        guard let core, !folderActionsBusy else { return nil }
        creatingFolder = true
        defer { creatingFolder = false }
        do {
            let folder = try await core.createFolder(accountId: account, name: name)
            // A new reload: one in flight read the folder list before this folder existed.
            await reload()
            if !folders.contains(where: { $0.id == folder.id }) { folders.append(folder) }
            return folder
        } catch {
            self.error = error.localizedDescription
            return nil
        }
    }

    /// Only after the person confirmed: the scope's Trash is deleted for good on the server.
    func emptyTrash() async {
        guard let core, mailbox == .trash, folder == nil, !folderActionsBusy else { return }
        emptyingTrash = true
        defer { emptyingTrash = false }
        // Undo could only point at mail that is gone now.
        if !undoChanges.isEmpty { undoChanges = []; notice = nil }
        selectedID = nil; message = nil; messages = []; expandedIDs = []; remoteImagesIDs = []
        do { try await core.emptyTrash(accountId: accountID) } catch { self.error = error.localizedDescription }
        await reload()
    }

    func setNickname(_ nickname: String, account: MailAccount) async {
        guard let core else { return }
        do {
            let saved = try await core.setAccountNickname(accountId: account.id, nickname: nickname)
            accountsRevision += 1
            accounts = accounts.map { $0.id == saved.id ? saved : $0 }
        } catch { self.error = error.localizedDescription }
    }

    /// "Your name" on desktop. An empty name falls back to the address.
    func setName(_ name: String, account: MailAccount) async {
        guard let core else { return }
        do {
            let saved = try await core.setAccountName(accountId: account.id, name: name)
            accountsRevision += 1
            accounts = accounts.map { $0.id == saved.id ? saved : $0 }
        } catch { self.error = error.localizedDescription }
    }

    /// Undo for the last Done, Later, Delete or Move: each message goes back where it was.
    func undoAction() async {
        guard let core, !undoChanges.isEmpty, !folderActionsBusy else { return }
        let changes = undoChanges
        undoChanges = []
        notice = nil
        actingIDs = Set(changes.map(\.id))
        defer { actingIDs = [] }
        if demo { demoHidden.subtract(changes.map(\.id)); await reload(); return }
        // One call per account, as the action ran: a refusal in one still puts the others back.
        for (_, group) in Dictionary(grouping: changes, by: \.account).sorted(by: { $0.key < $1.key }) {
            do { try await core.undo(changes: group) } catch { self.error = error.localizedDescription }
        }
        await reload()
    }

    /// DEBUG `-LagomDemoCompose`: a reply to the demo's HTML ticket, once, after the list that presents the sheet is up.
    private var demoComposed = false
    func openDemoCompose() async {
        guard Storage.composeScreen == "quote", !demoComposed, composeDraft == nil, let core,
              let row = rows.first(where: { $0.subject.hasPrefix("Stockholm C") }) else { return }
        demoComposed = true
        composeDraft = (try? await core.composeDraft(id: row.id, kind: .reply)).map { ComposeDraft(reply: $0, kind: .reply) }
    }

    func prepareCompose(id: Int64, kind: ComposeKind) async {
        guard let core, !preparingCompose, composeDraft == nil else { return }
        let selection = selectionRevision
        let selected = selectedID
        preparingCompose = true
        defer { preparingCompose = false }
        do {
            _ = try? await draftWrite?.value
            let saved = kind == .reply ? try await core.savedReply(id: id) : nil
            if let saved {
                guard selection == selectionRevision, selected == selectedID, composeDraft == nil else { return }
                restoreDraft(saved)
                return
            }
            let reply = try await core.composeDraft(id: id, kind: kind)
            guard selection == selectionRevision, selected == selectedID, composeDraft == nil else { return }
            composeDraft = ComposeDraft(reply: reply, kind: kind, email: accounts.first { $0.id == reply.account }?.email ?? "")
        } catch { if selection == selectionRevision, selected == selectedID { self.error = error.localizedDescription } }
    }

    func openDraft(_ row: DraftRow) async {
        guard let core, composeDraft == nil, !preparingCompose else { return }
        preparingCompose = true
        defer { preparingCompose = false }
        do {
            _ = try? await draftWrite?.value
            // A list row can predate the final save performed by a dismissed sheet.
            let saved = try await core.localDraft(id: row.id)
            guard composeDraft == nil else { return }
            restoreDraft(saved)
        } catch MailError.NotFound {
            draftRevision += 1
            drafts.removeAll { $0.id == row.id }
            savedDraftIDs.remove(row.id)
        } catch { self.error = error.localizedDescription }
    }

    private func restoreDraft(_ saved: LocalDraft) {
        savedDraftIDs.insert(saved.id)
        finishedDraftIDs.remove(saved.id)
        composeDraft = ComposeDraft(saved: saved)
    }

    // Serialize writes: cancelling a Swift task does not cancel an in-flight Rust SQLite write.
    private func save(_ draft: ComposeDraft) -> Task<Void, Error> {
        let previous = draftWrite
        let task = Task { @MainActor in
            _ = try? await previous?.value
            guard let core, !finishedDraftIDs.contains(draft.messageID), draft.hasContent || savedDraftIDs.contains(draft.messageID) else { return }
            let saved = try await draft.save(using: core)
            draftRevision += 1
            savedDraftIDs.insert(saved.id)
            drafts.removeAll { $0.id == saved.id }
            drafts.insert(saved, at: 0)
        }
        draftWrite = task
        return task
    }

    private func keep(_ draft: ComposeDraft) async {
        guard !composeBusy else { return }
        do { try await save(draft).value }
        catch {
            self.error = error.localizedDescription
            if composeDraft == nil, !finishedDraftIDs.contains(draft.messageID) {
                endingCompose = true
                composeDraft = draft
                endingCompose = false
            }
        }
    }

    func composeDisappeared(_ draft: ComposeDraft) {
        guard !composeBusy, !finishedDraftIDs.contains(draft.messageID) else { return }
        let pending = save(draft)
        Task {
            do { try await pending.value }
            catch {
                self.error = error.localizedDescription
                if composeDraft == nil, !finishedDraftIDs.contains(draft.messageID) {
                    endingCompose = true
                    composeDraft = draft
                    endingCompose = false
                }
            }
        }
    }

    func changeComposeAccount(_ account: String) async throws {
        guard let old = composeDraft, let core, !old.isReply, !old.restored, old.account != account, !composeBusy else { return }
        composeBusy = true
        defer { composeBusy = false }
        autosaveTask?.cancel()
        _ = try? await draftWrite?.value
        var replacement = old
        replacement.messageID = draftMessageID(email: accounts.first { $0.id == account }?.email ?? "")
        replacement.account = account
        // An untouched body is the old account's signature; the new account brings its own.
        if old.body == old.startBody {
            replacement.body = try await core.newMailBody(accountId: account)
            replacement.startBody = replacement.body
        }
        if old.hasContent || savedDraftIDs.contains(old.messageID) {
            // Save the replacement first so a failed account change cannot lose the original.
            let saved = try await replacement.save(using: core)
            draftRevision += 1
            drafts.insert(saved, at: 0)
            savedDraftIDs.insert(saved.id)
            try await core.deleteDraft(id: old.messageID)
        }
        draftRevision += 1
        drafts.removeAll { $0.id == old.messageID }
        savedDraftIDs.remove(old.messageID)
        finishedDraftIDs.insert(old.messageID)
        endingCompose = true
        composeDraft = replacement
        endingCompose = false
    }

    func closeCompose(discard: Bool) async throws {
        guard let draft = composeDraft, let core, !composeBusy else { return }
        composeBusy = true
        defer { composeBusy = false }
        autosaveTask?.cancel()
        if discard {
            _ = try? await draftWrite?.value
            try await core.deleteDraft(id: draft.messageID)
            draftRevision += 1
            drafts.removeAll { $0.id == draft.messageID }
            savedDraftIDs.remove(draft.messageID)
        } else { try await save(draft).value }
        endCompose()
    }

    func sendCompose() async throws {
        guard let draft = composeDraft, let core, !composeBusy else { return }
        composeBusy = true
        defer { composeBusy = false }
        autosaveTask?.cancel()
        try await save(draft).value
        _ = try await core.sendDraft(id: draft.messageID)
        draftRevision += 1
        drafts.removeAll { $0.id == draft.messageID }
        savedDraftIDs.remove(draft.messageID)
        endCompose()
        sendRevision += 1
        let sending = sendRevision
        undoChanges = []
        undoSendID = draft.messageID
        notice = "Sending…"
        let delay = sendDelay
        // Background sync never sends, so the mail leaves here even if the user locks the phone inside the Undo window.
        // shortcut: a sync already in flight ends the keep-alive early, upgrade if mail stalls in the outbox after locking.
        let release = keepAlive()
        Task { [weak self] in
            defer { release() }
            do { try await delay() } catch { return }
            guard let self else { return }
            if self.sendRevision == sending, self.undoSendID == draft.messageID { self.undoSendID = nil; self.notice = nil }
            await self.sync()
        }
    }

    func undoSend() async {
        guard let core, let id = undoSendID, composeDraft == nil, !composeBusy, !preparingCompose else { return }
        do {
            composeBusy = true
            defer { composeBusy = false }
            if try await core.undoSend(id: id) {
                draftRevision += 1
                let saved = try await core.localDraft(id: id)
                if composeDraft == nil { restoreDraft(saved) }
                notice = nil
            } else { notice = "Already sent" }
            if undoSendID == id { undoSendID = nil }
        } catch { self.error = error.localizedDescription }
    }

    private func endCompose() {
        if let draft = composeDraft { finishedDraftIDs.insert(draft.messageID) }
        endingCompose = true
        composeDraft = nil
        endingCompose = false
    }

    /// The core's words for the removal question: they name the drafts and sends only this device has. If the count
    /// fails, the words still warn; the demo has no store.
    func removalNote(_ account: MailAccount) async -> String {
        guard let core else { return "Your mail stays with your provider." }
        return (try? await core.removalNote(accountId: account.id))
            ?? "Your mail stays with your provider. Removing the account also deletes its drafts and unsent messages in lagom."
    }

    func remove(_ account: MailAccount) async {
        // The way out of the review demo: its fixture store stays as it is and the real store opens again.
        if Storage.review { setReview(false); return }
        guard let core else { return }
        do {
            try await core.removeAccount(id: account.id)
            if accountID == account.id { accountID = nil }
            await changeScope()
        } catch { self.error = error.localizedDescription }
    }
}

enum MailAction {
    case done, later, delete, move(MailFolder)
    var notice: String {
        switch self {
        case .done: "Moved to Done"
        case .later: "Moved to Later"
        case .delete: "Deleted"
        case .move(let folder): "Moved to \(folder.path)"
        }
    }
}

/// The core's plain text. uniffi.toml drops the generated conformance, which shows the enum's debug form.
extension MailError: LocalizedError {
    public var errorDescription: String? {
        switch self {
        case .NotFound: return "It is no longer here."
        case .Failed(let reason): return reason
        }
    }
}
