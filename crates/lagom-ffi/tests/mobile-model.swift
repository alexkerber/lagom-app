import Foundation

@MainActor final class FixtureCore: LagomCore, @unchecked Sendable {
    override func laterChoices() -> [LaterChoice] {
        [LaterChoice(label: "Later: this evening 18:00", untilUnix: 18_000),
         LaterChoice(label: "Later: tomorrow 08:00", untilUnix: 86_400),
         LaterChoice(label: "Later: next week, Monday 08:00", untilUnix: 604_800)]
    }
    override func cancelBackgroundSync() {}
    override func backgroundSync() async throws -> [MailRow] { [] }
    override func refreshContacts(accountId: String) async throws {}
    override func suggestContacts(accountId: String, query: String) -> [ContactSuggestion] { [] }
    var attachmentCalls = 0
    var attachmentGate: CheckedContinuation<Void, Never>?
    var suspendAttachment = false
    var failAttachment = false
    override func attachment(messageId: Int64, section: String) async throws -> Data {
        precondition(messageId == 42 && section == "2")
        attachmentCalls += 1
        if suspendAttachment { await withCheckedContinuation { attachmentGate = $0 } }
        if failAttachment { throw MailError.Failed(reason: "download failed") }
        return Data([0, 255])
    }
    var snoozed: ([Int64], Int64)?
    override func later(ids: [Int64], untilUnix: Int64) async throws -> [MailChange] { snoozed = (ids, untilUnix); return ids.map(change) }
    func change(_ id: Int64) -> MailChange {
        MailChange(id: id, account: "fixture", headerId: "m\(id)@example.test", fromFolder: 1, toFolder: 2, snoozedUntil: nil)
    }
    var undone: [MailChange] = []
    var removed: [MailRow] = []
    override func undo(changes: [MailChange]) async throws {
        undone += changes
        mail += removed.filter { row in changes.contains { $0.id == row.id } }
        mail.sort { $0.id < $1.id }
    }
    override func newMailBody(accountId: String) async throws -> String { "" }
    var deadline: Int64?
    var reads = 0
    var syncs = 0
    var suspendDone = false
    var doneContinuation: CheckedContinuation<Void, Error>?
    var flags: [Int64] = []
    var mail = (1...650).map { id in
        MailRow(id: Int64(id), account: "fixture", senderName: "Sender", senderAddress: "sender@example.test", subject: "Mail", preview: "", dateUnix: Int64(id), unread: true, hasAttachments: false, threadId: "thread-\(Int64(id))", messageCount: 1, messageIds: [Int64(id)])
    }
    var accountList: [MailAccount] = []
    override func accounts() async throws -> [MailAccount] { accountList }
    override func removeAccount(id: String) async throws { accountList.removeAll { $0.id == id } }
    override func setAccountName(accountId: String, name: String) async throws -> MailAccount {
        let index = accountList.firstIndex { $0.id == accountId }!
        let trimmed = name.trimmingCharacters(in: .whitespaces)
        accountList[index].displayName = trimmed.isEmpty ? accountList[index].email : trimmed
        return accountList[index]
    }
    override func setAccountNickname(accountId: String, nickname: String) async throws -> MailAccount {
        let index = accountList.firstIndex { $0.id == accountId }!
        let trimmed = nickname.trimmingCharacters(in: .whitespaces)
        accountList[index].nickname = trimmed.isEmpty ? nil : trimmed
        accountList[index].label = trimmed.isEmpty ? accountList[index].email : trimmed
        return accountList[index]
    }
    var folderList: [MailFolder] = []
    var folderRows: [Int64: [MailRow]] = [:]
    override func folders(accountId: String?) async throws -> [MailFolder] { folderList.filter { accountId == nil || $0.account == accountId } }
    override func folderMail(folderId: Int64, limit: UInt32, offset: UInt32) async throws -> [MailRow] {
        Array((folderRows[folderId] ?? []).dropFirst(Int(offset)).prefix(Int(limit)))
    }
    var moved: [([Int64], Int64)] = []
    override func moveToFolder(ids: [Int64], folderId: Int64) async throws -> [MailChange] {
        moved.append((ids, folderId))
        removed += mail.filter { ids.contains($0.id) }
        mail.removeAll { ids.contains($0.id) }
        return ids.map { var c = change($0); c.toFolder = folderId; return c }
    }
    var created: [(String, String)] = []
    override func createFolder(accountId: String, name: String) async throws -> MailFolder {
        created.append((accountId, name))
        if name.trimmingCharacters(in: .whitespaces).isEmpty { throw MailError.Failed(reason: "Enter a folder name") }
        let folder = MailFolder(id: 20 + Int64(created.count), account: accountId, name: name, path: name, depth: 0, unread: 0)
        folderList.append(folder)
        return folder
    }
    var emptied: [String?] = []
    var failEmpty = false
    override func emptyTrash(accountId: String?) async throws {
        emptied.append(accountId)
        if failEmpty { throw MailError.Failed(reason: "empty refused") }
    }
    override func sendFailures() async throws -> [SendFailure] { [] }
    override func localDrafts() async throws -> [DraftRow] { [] }
    var onMailbox: (() async -> Void)?
    override func mailbox(accountId: String?, mailbox: Mailbox, limit: UInt32, offset: UInt32) async throws -> [MailRow] {
        await onMailbox?()
        reads += 1
        precondition(limit <= 500)
        guard mailbox == .inbox else { return [] }
        let visible = mail.filter { $0.id != 1 || deadline == nil || Double(deadline!) <= Date().timeIntervalSince1970 }
        return Array(visible.dropFirst(Int(offset)).prefix(Int(limit)))
    }
    var conversationIDs: [Int64] = []
    override func conversation(messageId: Int64) async throws -> [MailMessage] {
        var result: [MailMessage] = []
        for id in conversationIDs.isEmpty ? [messageId] : conversationIDs { result.append(try await message(id: id)) }
        return result
    }
    override func message(id: Int64) async throws -> MailMessage {
        MailMessage(row: mail.first { $0.id == id }!, textBody: "body", htmlBody: nil, attachments: [])
    }
    // Mail without HTML asks the core for a body sync may have left out; the fixture has it already.
    var suspendInline = false
    var inlineGate: CheckedContinuation<Void, Never>?
    var flagsBeforeInline: [Int] = []
    override func loadInline(id: Int64) async throws {
        flagsBeforeInline.append(flags.count)
        if suspendInline { await withCheckedContinuation { inlineGate = $0 } }
    }
    override func markRead(id: Int64, read: Bool) async throws {
        flags.append(id)
        let index = mail.firstIndex { $0.id == id }!
        mail[index].unread = !read
    }
    override func done(ids: [Int64]) async throws -> [MailChange] {
        if suspendDone { try await withCheckedThrowingContinuation { doneContinuation = $0 } }
        removed += mail.filter { ids.contains($0.id) }
        mail.removeAll { ids.contains($0.id) }
        return ids.map(change)
    }
    override func nextSnooze() async throws -> Int64? {
        guard let deadline, Double(deadline) > Date().timeIntervalSince1970 else { return nil }
        return deadline
    }
    override func syncAll() async throws { syncs += 1 }
    override func syncAllWithProgress(progress: SyncProgress?) async throws { syncs += 1 }
}

@MainActor final class DraftFixtureCore: LagomCore, @unchecked Sendable {
    override func laterChoices() -> [LaterChoice] {
        [LaterChoice(label: "Later: this evening 18:00", untilUnix: 18_000),
         LaterChoice(label: "Later: tomorrow 08:00", untilUnix: 86_400),
         LaterChoice(label: "Later: next week, Monday 08:00", untilUnix: 604_800)]
    }
    override func cancelBackgroundSync() {}
    override func backgroundSync() async throws -> [MailRow] { [] }
    override func refreshContacts(accountId: String) async throws {}
    override func suggestContacts(accountId: String, query: String) -> [ContactSuggestion] { [] }
    var drafts: [String: LocalDraft] = [:]
    var saves = 0
    var gate: CheckedContinuation<Void, Never>?
    var suspendSave = false
    var fail = false
    var syncs = 0
    override func syncAll() async throws { syncs += 1 }
    override func syncAllWithProgress(progress: SyncProgress?) async throws { syncs += 1 }
    override func undoSend(id: String) async throws -> Bool {
        guard let sent, sent.id == id else { return false }
        drafts[id] = sent; self.sent = nil
        return true
    }
    var sent: LocalDraft?
    var failDraftList = false
    var suspendDraftList = false
    var draftListGate: CheckedContinuation<Void, Never>?
    override func accounts() async throws -> [MailAccount] { [] }
    override func folders(accountId: String?) async throws -> [MailFolder] { [] }
    override func nextSnooze() async throws -> Int64? { nil }
    override func sendFailures() async throws -> [SendFailure] { [] }
    override func mailbox(accountId: String?, mailbox: Mailbox, limit: UInt32, offset: UInt32) async throws -> [MailRow] {
        [MailRow(id: 1, account: "fixture", senderName: "Sender", senderAddress: "s@example.test", subject: "Inbox", preview: "", dateUnix: 0, unread: false, hasAttachments: false, threadId: "thread-\(1)", messageCount: 1, messageIds: [1])]
    }
    override func localDrafts() async throws -> [DraftRow] {
        let rows = drafts.values.map(\.row)
        if suspendDraftList { await withCheckedContinuation { draftListGate = $0 } }
        if failDraftList { throw MailError.Failed(reason: "draft list failed") }
        return rows
    }
    var onRestore: (() -> Void)?
    override func localDraft(id: String) async throws -> LocalDraft {
        onRestore?()
        guard let draft = drafts[id] else { throw MailError.NotFound }
        return draft
    }
    override func savedReply(id: Int64) async throws -> LocalDraft? { drafts.values.first }
    var signatures: [String: String] = [:]
    override func newMailBody(accountId: String) async throws -> String { signatures[accountId].map { "\n\n-- \n\($0)" } ?? "" }
    override func saveDraft(id: String, accountId: String, to: String, cc: String, bcc: String, subject: String, body: String,
                            replyTo: Int64?, attachments: [SendAttachment], quoted: QuotedMail?) async throws -> DraftRow {
        saves += 1
        if suspendSave { await withCheckedContinuation { gate = $0 } }
        if fail { throw MailError.Failed(reason: "save refused") }
        let saved = LocalDraft(id: id, account: accountId, to: to, cc: cc, subject: subject, body: body,
                              inReplyTo: nil, references: [], attachments: attachments, bcc: bcc, quoted: quoted)
        drafts[id] = saved
        return saved.row
    }
    override func deleteDraft(id: String) async throws {
        if fail { throw MailError.Failed(reason: "discard refused") }
        drafts[id] = nil
    }
    override func sendDraft(id: String) async throws -> String {
        if fail { throw MailError.Failed(reason: "enqueue refused") }
        sent = drafts.removeValue(forKey: id)
        return id
    }
}

@main
struct ModelChecks {
    @MainActor static func undoAndLater() async throws {
        let core = DraftFixtureCore(noHandle: .init())
        let gate = SendGate()
        let model = MailModel(sendDelay: { await gate.wait() }); model.core = core
        var draft = ComposeDraft(account: "fixture"); draft.body = "keep edits"
        draft.attachments = [SendAttachment(filename: "a.bin", mimeType: "application/octet-stream", data: Data([1, 2]))]
        model.composeDraft = draft
        try await model.sendCompose()
        precondition(model.undoSendID == draft.messageID && model.notice == "Sending…" && core.syncs == 0)
        await model.undoSend()
        precondition(model.composeDraft?.messageID == draft.messageID && model.composeDraft?.body == draft.body)
        precondition(model.composeDraft?.attachments == draft.attachments && model.undoSendID == nil)
        try await model.sendCompose()
        await gate.releaseFirst()
        let firstDeadline = ContinuousClock.now + .seconds(2)
        while core.syncs < 1 && ContinuousClock.now < firstDeadline { await Task.yield() }
        precondition(core.syncs == 1 && model.undoSendID == draft.messageID && model.notice == "Sending…",
                     "an earlier timer must not shorten the restored draft's new Undo window")
        core.sent = nil
        await model.undoSend()
        precondition(model.notice == "Already sent" && model.composeDraft == nil)
        await gate.release()
        let deadline = ContinuousClock.now + .seconds(2)
        while core.syncs < 2 && ContinuousClock.now < deadline { await Task.yield() }
        precondition(core.syncs == 2, "each send window must request sync")
        let raceGate = SendGate()
        let raced = MailModel(sendDelay: { await raceGate.wait() }); raced.core = core
        raced.composeDraft = draft
        try await raced.sendCompose()
        var newer = ComposeDraft(account: "fixture"); newer.body = "new editor"
        core.onRestore = { raced.composeDraft = newer }
        await raced.undoSend()
        precondition(raced.composeDraft?.messageID == newer.messageID && core.drafts[draft.messageID]?.body == draft.body,
                     "Undo must preserve an editor opened while restoration was pending")
        core.onRestore = nil
        await raceGate.release()
        let mail = FixtureCore(noHandle: .init()); model.core = mail
        for choice in mail.laterChoices() {
            await model.act(.later, id: 1, until: choice.untilUnix)
            precondition(mail.snoozed?.0 == [1] && mail.snoozed?.1 == choice.untilUnix)
        }
        await model.act(.later, id: 1)
        precondition(mail.snoozed?.1 == 86_400)
        print("MailModel: undo restore, already sent, expiry sync and Later choices passed")
    }

    @MainActor static func listReadActionIncludesOlderUnreadMembers() async {
        let core = FixtureCore(noHandle: .init())
        core.mail = Array(core.mail.prefix(3))
        core.mail[1].unread = false
        let model = MailModel(); model.core = core
        var row = core.mail[1]
        row.messageIds = [2, 1]; row.messageCount = 2; row.unread = true
        await model.setRead(row: row)
        precondition(core.flags == [2, 1] && core.mail.map(\.unread) == [false, false, true])
        row.unread = false
        await model.setRead(row: row)
        precondition(core.flags == [2, 1, 2, 1] && core.mail.map(\.unread) == [true, true, true])
    }

    @MainActor static func selectedThreadActionSurvivesRepresentativeChange() async {
        let core = FixtureCore(noHandle: .init())
        core.mail = Array(core.mail.prefix(3))
        core.mail[0].unread = false
        let model = MailModel(); model.core = core; model.selectedID = 1
        await model.select(1)
        core.mail[1].messageIds = [2, 1]; core.mail[1].messageCount = 2
        core.mail.removeFirst()
        await model.sync()
        precondition(model.selectedID == 1 && model.rows.map(\.id) == [2, 3])
        await model.act(.done, id: model.selectedID!)
        precondition(core.mail.map(\.id) == [3] && model.selectedID == nil)
    }

    @MainActor static func explicitlyOpenedReadMemberStartsExpanded() async {
        let core = FixtureCore(noHandle: .init())
        core.conversationIDs = [1, 2, 3, 4]
        for index in [0, 1, 3] { core.mail[index].unread = false }
        let model = MailModel(); model.core = core; model.selectedID = 1
        await model.select(1)
        precondition(model.message?.row.id == 1 && model.expandedIDs == [1, 3, 4])
        precondition(core.flags == [3])
    }

    @MainActor static func readFlagsDoNotWaitForBodyDownloads() async {
        let core = FixtureCore(noHandle: .init())
        core.conversationIDs = [1, 2]
        core.suspendInline = true
        let model = MailModel(); model.core = core; model.selectedID = 1
        let opening = Task { await model.select(1) }
        // Bounded so a regression fails instead of hanging.
        for _ in 0..<10_000 where core.flags.count < 2 || core.inlineGate == nil { await Task.yield() }
        precondition(core.flags == [1, 2] && core.inlineGate != nil, "read flags go out while a body downloads")
        core.suspendInline = false
        core.inlineGate?.resume()
        await opening.value
        // The core runs one network call at a time: every flag went out before the first download.
        precondition(core.flagsBeforeInline == [2, 2])
    }

    @MainActor static func attachments() async throws {
        for (name, safe) in [("../../file.txt", "file.txt"), ("..\\file.txt", "file.txt"),
                             (" \0\n", "attachment"), ("", "attachment"), ("..", "attachment"),
                             (" a\u{7f}b ", "ab")] { precondition(safeAttachmentName(name) == safe) }
        precondition(safeAttachmentName(String(repeating: "x", count: 121)).count == 120)
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let model = MailModel(attachmentDirectory: root.appendingPathComponent("attachments"))
        let core = FixtureCore(noHandle: .init()); model.core = core
        let part = MailAttachment(section: "2", filename: "../fixture.bin", mimeType: "", size: 2)
        core.suspendAttachment = true
        let pending = Task { await model.openAttachment(messageID: 42, part: part) }
        while core.attachmentGate == nil { await Task.yield() }
        await model.openAttachment(messageID: 42, part: part)
        precondition(core.attachmentCalls == 1 && model.downloadingAttachments == ["42:2"])
        core.attachmentGate?.resume(); await pending.value
        let url = model.attachmentURL!
        let bytes = try Data(contentsOf: url)
        precondition(bytes == Data([0, 255]) && url.lastPathComponent == "fixture.bin")
        precondition(UUID(uuidString: url.deletingLastPathComponent().lastPathComponent) != nil)
        precondition(url.deletingLastPathComponent().deletingLastPathComponent().path == model.attachmentDirectory.path)
        precondition(model.downloadingAttachments.isEmpty)
        model.attachmentURL = nil
        core.suspendAttachment = false; core.failAttachment = true
        await model.openAttachment(messageID: 42, part: part)
        precondition(model.attachmentURL == nil && model.error != nil && model.downloadingAttachments.isEmpty)
        model.error = nil; core.failAttachment = false; core.suspendAttachment = true; core.attachmentGate = nil
        let stale = Task { await model.openAttachment(messageID: 42, part: part) }
        while core.attachmentGate == nil { await Task.yield() }
        await model.select(nil)
        core.attachmentGate?.resume(); await stale.value
        precondition(model.attachmentURL == nil && model.downloadingAttachments.isEmpty)
        print("Attachment safe names, bytes, double tap, error and stale selection checks passed")
    }

    @MainActor static func mailtoOpensANewDraft() async {
        // The real core parser, through the generated binding.
        let link = "mailto:a@example.test?cc=c@example.test&bcc=hidden@example.test&subject=Hi%0D%0ABcc:%20x@example.test&body=Line%201%0D%0ALine%202"
        let mail = parseMailto(url: link)!
        precondition(parseMailto(url: "https://example.test") == nil)
        let draft = ComposeDraft(mailto: mail, account: "fixture", email: "me@example.test")
        precondition(draft.to == "a@example.test" && draft.cc == "c@example.test" && draft.account == "fixture")
        precondition(draft.subject == "Hi  Bcc: x@example.test" && draft.body == "Line 1\nLine 2")
        precondition(!draft.isReply && draft.replyTo == nil && draft.messageID.hasSuffix("@example.test>"))
        precondition(![draft.to, draft.cc, draft.subject, draft.body].contains { $0.contains("hidden@example.test") })
        precondition(draft.bcc == "hidden@example.test" && draft.showBcc, "a link's Bcc shows in its own field")
        let core = FixtureCore(noHandle: .init())
        core.accountList = [MailAccount(id: "fixture", email: "me@example.test", displayName: "Me")]
        let model = MailModel()
        await model.openMailto(link)
        precondition(model.composeDraft == nil && model.pendingMailto != nil, "a link waits for the store")
        model.core = core
        await model.reload()
        precondition(model.composeDraft?.to == "a@example.test" && model.pendingMailto == nil)
        precondition(model.composeDraft?.bcc == "hidden@example.test" && model.notice == nil)
        let opened = model.composeDraft?.id
        await model.reload()
        precondition(model.composeDraft?.id == opened, "a later reload must not open the link again")
        await model.openMailto("https://example.test")
        precondition(model.error == "lagom could not read this mail link.")
        // An open message is saved before the link replaces it; a failed save keeps it open.
        let drafts = DraftFixtureCore(noHandle: .init())
        let busy = MailModel(); busy.core = drafts; busy.accountID = "fixture"
        var open = ComposeDraft(account: "fixture"); open.body = "unsaved"
        busy.composeDraft = open
        drafts.fail = true
        await busy.openMailto(link)
        precondition(busy.composeDraft?.messageID == open.messageID && busy.error != nil, "a failed save keeps the open message")
        drafts.fail = false; busy.error = nil
        drafts.signatures["fixture"] = "Team"
        await busy.openMailto(link)
        precondition(busy.composeDraft?.to == "a@example.test" && drafts.drafts[open.messageID]?.body == "unsaved")
        precondition(busy.composeDraft?.body == "Line 1\nLine 2\n\n-- \nTeam", "the link's body sits above the signature")
        print("MailModel: mailto link to draft passed")
    }

    /// Done offers Undo for 5 s; Undo hands the core back exactly what Done changed.
    @MainActor static func undoDoneAndNewMailSignature() async throws {
        let core = FixtureCore(noHandle: .init())
        core.mail = Array(core.mail.prefix(3))
        let gate = SendGate()
        let model = MailModel(sendDelay: { await gate.wait() }); model.core = core
        await model.reload()
        await model.act(.done, id: 2)
        precondition(model.notice == "Moved to Done" && model.undoChanges == [core.change(2)] && model.rows.map(\.id) == [1, 3])
        await model.undoAction()
        precondition(core.undone == [core.change(2)] && model.undoChanges.isEmpty && model.notice == nil)
        precondition(model.rows.map(\.id) == [1, 2, 3], "Undo brings the row back")
        // An older timer must not end a newer window, even for equal changes.
        let windows = SendGate()
        let again = MailModel(sendDelay: { await windows.wait() }); again.core = core
        await again.reload()
        await again.act(.later, id: 1)
        await again.undoAction()
        await again.act(.later, id: 1)
        await windows.releaseFirst()
        for _ in 0..<50 { await Task.yield() }
        precondition(again.notice == "Moved to Later" && !again.undoChanges.isEmpty, "the first window's timer ended the second")
        await windows.release()
        await model.act(.later, id: 1)
        precondition(model.notice == "Moved to Later" && !model.undoChanges.isEmpty)
        core.undone = []
        await gate.release()
        let deadline = ContinuousClock.now + .seconds(2)
        while model.notice != nil && ContinuousClock.now < deadline { await Task.yield() }
        precondition(model.notice == nil && model.undoChanges.isEmpty, "the Undo window ends")
        await model.undoAction()
        precondition(core.undone.isEmpty, "nothing to undo after the window")

        let drafts = DraftFixtureCore(noHandle: .init())
        drafts.signatures = ["work": "Work team"]
        let compose = MailModel(); compose.core = drafts
        await compose.newMessage(account: "work")
        let opened = compose.composeDraft!
        precondition(opened.body == "\n\n-- \nWork team" && !opened.hasContent, "an untouched signature is no draft")
        try await compose.changeComposeAccount("home")
        precondition(compose.composeDraft?.body == "" && compose.composeDraft?.account == "home", "the new account brings its own signature")
        var edited = compose.composeDraft!; edited.body = "Hello"; compose.composeDraft = edited
        try await compose.changeComposeAccount("work")
        precondition(compose.composeDraft?.body == "Hello", "an edited body stays")
        let empty = Mailto(to: [], cc: [], bcc: [], subject: "", body: "")
        precondition(!ComposeDraft(mailto: empty, account: "work", signature: "\n\n-- \nWork team").hasContent, "a link's signature alone is no draft")
        precondition(ComposeDraft(mailto: Mailto(to: [], cc: [], bcc: [], subject: "", body: "Hi"), account: "work", signature: "s").hasContent)
        print("MailModel: Undo for Done and Later, and new mail signature passed")
    }

    /// Folders open their mail and narrow the account; Move offers Undo; a folder the server dropped closes.
    @MainActor static func foldersMoveEmptyTrashAndName() async throws {
        let core = FixtureCore(noHandle: .init())
        core.mail = Array(core.mail.prefix(3))
        core.accountList = [MailAccount(id: "fixture", email: "f@example.test", displayName: "f@example.test")]
        let receipts = MailFolder(id: 10, account: "fixture", name: "Receipts", path: "Receipts", depth: 0, unread: 1)
        let elsewhere = MailFolder(id: 11, account: "other", name: "Elsewhere", path: "Elsewhere", depth: 0, unread: 0)
        core.folderList = [receipts, elsewhere]
        core.folderRows = [10: [MailRow(id: 70, account: "fixture", senderName: "Shop", senderAddress: "shop@example.test", subject: "Receipt", preview: "", dateUnix: 70, unread: true, hasAttachments: false, threadId: "r", messageCount: 1, messageIds: [70])]]
        let gate = SendGate()
        let model = MailModel(sendDelay: { await gate.wait() }); model.core = core
        await model.reload()
        precondition(model.folders == [receipts, elsewhere], "every account's folders load with the list")
        precondition(model.moveTargets(account: "fixture") == [receipts], "a message moves only within its account")
        await model.act(.move(receipts), id: 2)
        precondition(core.moved.count == 1 && core.moved[0].0 == [2] && core.moved[0].1 == 10)
        precondition(model.notice == "Moved to Receipts" && model.undoChanges.first?.toFolder == 10 && model.rows.map(\.id) == [1, 3])
        await model.undoAction()
        precondition(model.rows.map(\.id) == [1, 2, 3], "Undo brings the moved row back")
        model.open(receipts)
        precondition(model.accountID == "fixture" && model.folder == receipts)
        await model.changeScope()
        precondition(model.rows.map(\.id) == [70] && model.moveTargets(account: "fixture").isEmpty, "the open folder is no target")
        model.searchText = "receipt"
        precondition(model.moveTargets(account: "fixture") == [receipts], "search covers the account, so the open folder is a target")
        model.searchText = ""
        model.mailbox = .inbox
        precondition(model.folder == nil, "choosing a mailbox leaves the folder")
        model.open(receipts)
        core.folderList = [elsewhere]
        await model.changeScope()
        precondition(model.folder == nil, "a folder the server dropped closes")

        // Empty Trash runs only in Trash, and ends any Undo, which could only point at deleted mail.
        model.mailbox = .inbox
        model.accountID = nil
        await model.changeScope()
        await model.emptyTrash()
        precondition(core.emptied.isEmpty, "never outside Trash")
        await model.act(.done, id: 1)
        model.mailbox = .trash
        await model.changeScope()
        await model.emptyTrash()
        precondition(core.emptied == [nil] && model.undoChanges.isEmpty && model.notice == nil && !model.working)
        core.failEmpty = true
        model.accountID = "fixture"
        await model.emptyTrash()
        precondition(core.emptied == [nil, "fixture"] && model.error == "empty refused" && !model.working)
        await gate.release()

        await model.setName("  Ada ", account: model.accounts[0])
        precondition(model.accounts[0].displayName == "Ada")
        await model.setNickname(" Work ", account: model.accounts[0])
        precondition(model.accounts[0].label == "Work" && model.accounts[0].displayName == "Ada")
        await model.setNickname(" ", account: model.accounts[0])
        precondition(model.accounts[0].nickname == nil && model.accounts[0].label == "f@example.test")
        await model.setName("", account: model.accounts[0])
        precondition(model.accounts[0].displayName == "f@example.test", "an empty name falls back to the address")
        print("MailModel: folders, Move with Undo, Empty Trash and account name passed")
    }

    @MainActor static func reloadKeepsAccountEditsMadeWhileReadingMail() async {
        let core = FixtureCore(noHandle: .init())
        core.accountList = [MailAccount(id: "fixture", email: "me@example.test", displayName: "Me")]
        core.mail = Array(core.mail.prefix(3))
        let model = MailModel(); model.core = core
        await model.reload()
        core.onMailbox = { await model.setName("Ada", account: model.accounts[0]) }
        core.mail.removeFirst()
        await model.reload()
        precondition(model.accounts[0].displayName == "Ada" && model.rows == core.mail)
        core.onMailbox = { await model.setNickname("Work", account: model.accounts[0]) }
        core.mail.removeFirst()
        await model.reload()
        precondition(model.accounts[0].label == "Work" && model.rows == core.mail)
        core.onMailbox = nil
    }

    /// "New folder" lists the folder at once and shows core's refusal in its own words.
    @MainActor static func newFolderListsAtOnceAndShowsRefusals() async {
        let core = FixtureCore(noHandle: .init())
        core.mail = Array(core.mail.prefix(2))
        core.accountList = [MailAccount(id: "fixture", email: "f@example.test", displayName: "f@example.test")]
        let model = MailModel(); model.core = core
        await model.reload()
        let taxes = await model.createFolder("Taxes", account: "fixture")
        precondition(taxes?.name == "Taxes" && core.created.map(\.0) == ["fixture"])
        precondition(model.folders == [taxes!] && model.moveTargets(account: "fixture") == [taxes!], "the new folder is a Move to target at once")
        let blank = await model.createFolder("  ", account: "fixture")
        precondition(blank == nil && model.error == "Enter a folder name" && model.folders == [taxes!], "a refusal shows core's words and lists nothing")
        model.core = nil
        let offline = await model.createFolder("Later", account: "fixture")
        precondition(offline == nil && core.created.count == 2, "no core, no call")
        print("MailModel: New folder passed")
    }

    @MainActor static func main() async throws {
        swipeStagesFollowTheDesktop()
        try await foldersMoveEmptyTrashAndName()
        await reloadKeepsAccountEditsMadeWhileReadingMail()
        await newFolderListsAtOnceAndShowsRefusals()
        try await undoDoneAndNewMailSignature()
        await mailtoOpensANewDraft()
        await listReadActionIncludesOlderUnreadMembers()
        await selectedThreadActionSurvivesRepresentativeChange()
        await explicitlyOpenedReadMemberStartsExpanded()
        await readFlagsDoNotWaitForBodyDownloads()
        print("Conversation row read, changed representative, explicit expansion and body download regressions passed")
        let conversationCore = FixtureCore(noHandle: .init())
        conversationCore.conversationIDs = [1, 2, 3]
        conversationCore.mail[0].unread = false
        conversationCore.mail[2].unread = false
        let conversationModel = MailModel(); conversationModel.core = conversationCore; conversationModel.selectedID = 3
        await conversationModel.select(3)
        precondition(conversationModel.messages.map { $0.row.id } == [1, 2, 3])
        precondition(conversationModel.expandedIDs == [2, 3] && conversationCore.flags == [2])
        conversationModel.loadRemoteImages(id: 2)
        await conversationModel.toggleMessage(2)
        await conversationModel.setRead(id: 2, read: false)
        await conversationModel.toggleMessage(2)
        precondition(!conversationModel.messages[1].row.unread && conversationCore.flags == [2, 2, 2])
        await conversationModel.toggleMessage(1)
        precondition(conversationModel.expandedIDs == [1, 2, 3] && conversationModel.remoteImagesIDs == [2])
        conversationModel.rows = [conversationCore.mail[2]]
        conversationModel.rows[0].messageCount = 2
        conversationModel.rows[0].messageIds = [3, 1]
        await conversationModel.act(.done, id: 3)
        precondition(!conversationCore.mail.contains { $0.id == 1 || $0.id == 3 })
        await conversationModel.changeScope()
        precondition(conversationModel.messages.isEmpty && conversationModel.expandedIDs.isEmpty && conversationModel.remoteImagesIDs.isEmpty)

        let first = MailRow(id: 1, account: "a", senderName: "", senderAddress: "sender@example.test", subject: "First", preview: "", dateUnix: 1, unread: false, hasAttachments: false, threadId: "thread-\(1)", messageCount: 1, messageIds: [1])
        precondition(mailNotices([]).isEmpty)
        precondition(mailNotices([first]) == [MailNotice(target: MailTarget(account: "a", message: 1), title: "sender@example.test", body: "First")])
        var second = first; second.id = 2; second.dateUnix = 2; second.subject = "Second"
        var named = first; named.account = "b"; named.senderName = "Sender"
        let notices = mailNotices([first, named, second])
        precondition(notices.count == 2 && notices[0] == MailNotice(target: MailTarget(account: "a", message: 2), title: "2 new messages", body: "Second\nFirst"))
        precondition(notices[1].title == "Sender")
        let notificationModel = MailModel()
        notificationModel.mailbox = .sent; notificationModel.searchText = "old"
        notificationModel.openNotification(MailTarget(account: "fixture", message: 42))
        await notificationModel.changeScope()
        precondition(notificationModel.notificationTarget != nil)
        notificationModel.core = FixtureCore(noHandle: .init())
        await notificationModel.changeScope()
        precondition(notificationModel.accountID == "fixture" && notificationModel.mailbox == .inbox && notificationModel.searchText.isEmpty)
        precondition(notificationModel.selectedID == 42 && notificationModel.notificationTarget == nil)
        await notificationModel.select(notificationModel.selectedID)
        precondition(notificationModel.message?.row.id == 42)

        precondition(recipientToken("") == "")
        precondition(recipientToken("  ") == "")
        precondition(recipientToken("An") == "An")
        precondition(recipientToken("one@example.com,  An ") == "An")
        precondition(recipientToken("one@example.com;\r\nAn") == "An")
        precondition(recipientToken("one@example.com, ") == "")
        precondition(recipientToken("\"Team, West\" <west@example.com>, An") == "An")
        precondition(recipientToken("\"Team, West") == "\"Team, West")
        precondition(recipientToken("\"Team\\\", West\" <west@example.com>; An") == "An")
        precondition(recipientToken("One (team, (west; east)) <one@example.com>, An") == "An")
        precondition(recipientToken("odd <one,two") == "odd <one,two")
        precondition(recipientToken("Åsa@example.com, Éq") == "Éq")
        precondition(recipientToken("An", replacingWith: "\"Team, West\" <west@example.com>") == "\"Team, West\" <west@example.com>, ")
        precondition(recipientToken("one@example.com,  An", replacingWith: "\"Team, West\" <west@example.com>") == "one@example.com,  \"Team, West\" <west@example.com>, ")
        precondition(recipientToken("\"Team, West\" <west@example.com>, We", replacingWith: "\"Team, West\" <west@example.com>") == "\"Team, West\" <west@example.com>, \"Team, West\" <west@example.com>, ")
        precondition(recipientToken("one@example.com;\r\nWe", replacingWith: "\"Team, West\" <west@example.com>") == "one@example.com;\r\n\"Team, West\" <west@example.com>, ")
        precondition(recipientToken("\"Team, W", replacingWith: "\"Team, West\" <west@example.com>") == "\"Team, West\" <west@example.com>, ")
        print("Recipient token checks passed")
        if CommandLine.arguments.contains("--wake") {
            await wake()
            return
        }
        try await undoAndLater()
        try await attachments()
        try await draftReload()
        try await draftLifecycle()
        try await pickedAttachments()
        await openingDuringArchive()
        await launchGate()
        let core = FixtureCore(noHandle: .init())
        let model = MailModel()
        model.core = core
        await model.reload()
        await model.reload(more: true)
        precondition(model.rows.count == 200)
        model.selectedID = 150
        await model.select(150)
        precondition(model.rows.count == 200, "mark-read discarded the second page")
        precondition(model.rows.contains { $0.id == 150 && !$0.unread })
        precondition(model.selectedID == 150 && model.message?.row.id == 150)
        for _ in 0..<4 { await model.reload(more: true) }
        precondition(model.rows.count == 600)
        await model.sync()
        precondition(model.rows.count == 600 && model.hasMore, "sync discarded loaded pages")
        await model.act(.done, id: 1)
        precondition(model.rows.count == 600 && model.rows.first?.id == 2, "action discarded loaded pages")
        await model.reload(more: true)
        precondition(model.rows.count == 649 && !model.hasMore)
        await model.reload()
        precondition(model.rows.count == 649 && !model.hasMore)
        await model.changeScope()
        precondition(model.rows.count == 100 && model.selectedID == nil)
        model.mailbox = .done
        await model.changeScope()
        precondition(model.rows.isEmpty && !model.hasMore)
        print("MailModel: pagination regression passed")
    }

    @MainActor static func draftReload() async throws {
        for (email, domain) in [("name@earlier@example.test", "example.test"), ("missing", "localhost")] {
            let id = draftMessageID(email: email)
            precondition(id.hasSuffix("@\(domain)>"))
            precondition(id.dropFirst().prefix(32).allSatisfy { "0123456789abcdef".contains($0) })
            precondition(id.count == 35 + domain.count)
        }
        let core = DraftFixtureCore(noHandle: .init())
        let model = MailModel(); model.core = core
        core.failDraftList = true
        await model.reload()
        precondition(model.rows.map(\.id) == [1] && model.error != nil)
        core.failDraftList = false
        model.composeDraft = ComposeDraft(account: "fixture")
        model.composeDraft?.body = "saved"
        try await model.closeCompose(discard: false)
        await model.openDraft(model.drafts[0])
        core.suspendDraftList = true
        let load = Task { await model.reload() }
        while core.draftListGate == nil { await Task.yield() }
        try await model.closeCompose(discard: true)
        core.draftListGate?.resume()
        await load.value
        precondition(model.drafts.isEmpty && model.savedDraftIDs.isEmpty)
        precondition(model.rows.map(\.id) == [1])
        core.suspendDraftList = false
        model.composeDraft = ComposeDraft(account: "fixture")
        model.composeDraft?.body = "deleted elsewhere"
        try await model.closeCompose(discard: false)
        let row = model.drafts[0]
        core.drafts = [:]
        await model.openDraft(row)
        precondition(model.drafts.isEmpty && model.composeDraft == nil)
        print("MailModel: Message-ID, isolated draft reload, discard race and missing draft passed")
    }

    @MainActor static func pickedAttachments() async throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let pdf = folder.appendingPathComponent(" report.pdf"), odd = folder.appendingPathComponent("notes.zzz")
        try Data([1, 2, 3]).write(to: pdf); try Data([4]).write(to: odd)
        let files = try [pdf, odd].map(readAttachment)
        precondition(files.map(\.filename) == ["report.pdf", "notes.zzz"] && files[0].data == Data([1, 2, 3]))
        precondition(files.map(\.mimeType) == ["application/pdf", "application/octet-stream"])
        let core = DraftFixtureCore(noHandle: .init())
        let model = MailModel(); model.core = core
        model.composeDraft = ComposeDraft(account: "fixture")
        model.composeDraft?.attachments += files
        precondition(model.composeDraft?.attachmentsTooLarge == false)
        model.composeDraft?.attachments.append(SendAttachment(filename: "big.bin", mimeType: "application/octet-stream", data: Data(count: attachmentWarningBytes)))
        precondition(model.composeDraft?.attachmentsTooLarge == true, "over 20 MB in total must warn")
        model.composeDraft?.attachments.remove(at: 2)
        precondition(model.composeDraft?.attachmentsTooLarge == false)
        for _ in 0..<50 where core.drafts.values.first?.attachments != files { try await Task.sleep(for: .milliseconds(100)) }
        precondition(core.drafts.values.first?.attachments == files, "picked files must autosave")
        try await model.closeCompose(discard: false)
        await model.openDraft(core.drafts.values.first!.row)
        precondition(model.composeDraft?.attachments == files, "a restored draft keeps picked files")
        try await model.closeCompose(discard: true)
        print("MailModel: picked attachments read, warn, remove, autosave and restore passed")
    }

    @MainActor static func draftLifecycle() async throws {
        let core = DraftFixtureCore(noHandle: .init())
        let model = MailModel(); model.core = core
        model.composeDraft = ComposeDraft(account: "fixture")
        model.composeDraft?.body = "first"
        try await Task.sleep(for: .milliseconds(300))
        model.composeDraft?.body = "latest"
        try await Task.sleep(for: .milliseconds(300))
        precondition(core.saves == 0, "edits must debounce")
        // CI runners oversleep; poll instead of racing the 0.5 s debounce.
        for _ in 0..<50 where core.drafts.values.first?.body != "latest" { try await Task.sleep(for: .milliseconds(100)) }
        precondition(core.drafts.values.first?.body == "latest")
        let sheetID = model.composeDraft!.id
        let old = model.composeDraft!.messageID
        try await model.changeComposeAccount("second")
        precondition(model.composeDraft!.messageID != old && core.drafts.count == 1)
        precondition(model.composeDraft!.id == sheetID, "account change replaced sheet identity")
        precondition(core.drafts.values.first?.account == "second" && core.drafts.values.first?.body == "latest")
        model.composeDraft?.body = ""
        // CI runners oversleep; poll instead of racing the 0.5 s debounce.
        for _ in 0..<50 where core.drafts.values.first?.body != "" { try await Task.sleep(for: .milliseconds(100)) }
        precondition(core.drafts.values.first?.body == "", "clearing text must autosave")
        model.composeDraft?.body = "latest"
        model.composeDraft?.subject = "Last edit"
        try await model.closeCompose(discard: false)
        precondition(model.composeDraft == nil && core.drafts.values.first?.subject == "Last edit")
        model.selectedID = 42
        await model.prepareCompose(id: 42, kind: .reply)
        precondition(model.composeDraft?.body == "latest" && model.composeDraft?.restored == true)
        model.composeDraft?.body = "keep after error"
        core.fail = true
        do { try await model.closeCompose(discard: false); preconditionFailure("save should fail") } catch { }
        do { try await model.closeCompose(discard: true); preconditionFailure("discard should fail") } catch { }
        precondition(model.composeDraft?.body == "keep after error")
        core.fail = false
        try await model.sendCompose()
        precondition(model.composeDraft == nil && core.drafts.isEmpty && core.sent?.body == "keep after error")
        model.composeDraft = ComposeDraft(account: "fixture")
        model.composeDraft?.body = "dismissed"
        model.composeDraft = nil
        try await Task.sleep(for: .milliseconds(100))
        precondition(core.drafts.values.first?.body == "dismissed", "dismissal must flush")
        let stale = core.drafts.values.first!.row
        core.drafts[stale.id]?.body = "latest on disk"
        await model.openDraft(stale)
        precondition(model.composeDraft?.body == "latest on disk", "opening must not restore an old list snapshot")
        core.suspendSave = true
        model.composeDraft?.body = "discard me"
        while core.gate == nil { await Task.yield() }
        let close = Task { try await model.closeCompose(discard: true) }
        await Task.yield()
        precondition(model.composeDraft != nil)
        core.gate?.resume()
        try await close.value
        try await Task.sleep(for: .milliseconds(600))
        precondition(model.composeDraft == nil && core.drafts.isEmpty, "a delayed save resurrected a discard")
        print("MailModel: durable draft lifecycle passed")
    }

    @MainActor static func openingDuringArchive() async {
        for rejected in [false, true] {
            let core = FixtureCore(noHandle: .init())
            core.suspendDone = true
            let model = MailModel()
            model.core = core
            let pending = Task { await model.act(.done, id: 1) }
            while core.doneContinuation == nil { await Task.yield() }
            await model.setRead(id: 1, read: true)
            precondition(core.flags.isEmpty, "the archived message must remain guarded")
            model.selectedID = 2
            await model.select(2)
            precondition(core.flags == [2], "opening another message dropped its read update")
            precondition(model.message?.row.unread == false && model.rows[1].unread == false)
            precondition(core.mail[1].unread == false && model.working)
            if rejected { core.doneContinuation?.resume(throwing: MailError.Failed(reason: "archive refused")) }
            else { core.doneContinuation?.resume() }
            await pending.value
            precondition(!model.working && model.selectedID == 2 && model.message?.row.id == 2)
            precondition(model.message?.row.unread == false && model.rows.first { $0.id == 2 }?.unread == false)
            precondition((model.error != nil) == rejected)
        }
        print("MailModel: opening during archive regression passed (success and failure)")
    }

    /// The gate as `LagomApp` feeds it: the intro without an account, the notifications step once, back to the intro.
    @MainActor static func launchGate() async {
        let core = FixtureCore(noHandle: .init())
        let model = MailModel()
        var asked = false
        let stage = { LaunchStage(storeOpen: model.core != nil, hasAccount: !model.accounts.isEmpty,
                                  notificationsAsked: asked, notificationsUndecided: true) }
        precondition(stage() == .loading)
        model.core = core
        await model.reload()
        precondition(stage() == .intro)
        let account = MailAccount(id: "fixture", email: "me@example.test", displayName: "Me")
        core.accountList = [account]
        await model.reload()
        precondition(stage() == .notifications)
        asked = true
        precondition(stage() == .app)
        await model.remove(account)
        precondition(stage() == .intro, "removing the last account returns to the intro")
        precondition(LaunchStage(storeOpen: true, hasAccount: true, notificationsAsked: false, notificationsUndecided: nil) == .loading)
        precondition(LaunchStage(storeOpen: true, hasAccount: true, notificationsAsked: false, notificationsUndecided: false) == .app)
        print("Launch gate checks passed")
    }

    /// Desktop's `swipe_threshold_decides_the_move` and `long_left_swipe_deletes` on a 400 pt row.
    static func swipeStagesFollowTheDesktop() {
        let stage = { (dx: Double, canDelete: Bool) in SwipeStage(dx: dx, width: 400, canDelete: canDelete) }
        precondition(stage(0, true) == nil && stage(119, true) == nil && stage(-119, true) == nil)
        precondition(stage(120, true) == .done && stage(-120, true) == .later)
        precondition(stage(-239, true) == .later && stage(-240, true) == .delete)
        precondition(stage(-300, false) == .later, "without Delete, Later stays the furthest stage")
        print("Swipe stages: passed")
    }

    @MainActor static func wake() async {
        let core = FixtureCore(noHandle: .init())
        let model = MailModel()
        model.core = core
        core.deadline = Int64(Date().timeIntervalSince1970) + 2
        await model.reload()
        precondition(!model.rows.contains { $0.id == 1 })
        try? await Task.sleep(for: .seconds(Double(core.deadline!) - Date().timeIntervalSince1970 + 0.2))
        precondition(model.rows.contains { $0.id == 1 }, "foreground Inbox did not wake snoozed mail")
        precondition(core.syncs == 0, "deadline wake must stay local")
        core.deadline = Int64(Date().timeIntervalSince1970) + 2
        await model.reload()
        precondition(!model.rows.contains { $0.id == 1 })
        await model.setForeground(false)
        let reads = core.reads
        try? await Task.sleep(for: .seconds(Double(core.deadline!) - Date().timeIntervalSince1970 + 0.2))
        precondition(core.reads == reads, "backgrounding must cancel the wake")
        await model.setForeground(true)
        precondition(model.rows.contains { $0.id == 1 }, "resume must reload expired mail")
        core.deadline = Int64(Date().timeIntervalSince1970) + 2
        await model.reload()
        core.deadline = nil
        await model.reload()
        let afterCancel = core.reads
        try? await Task.sleep(for: .seconds(2.2))
        precondition(core.reads == afterCancel, "removing a snooze must cancel its wake")
        print("MailModel: foreground wake regression passed")
    }
}

private extension LocalDraft {
    var row: DraftRow { DraftRow(id: id, account: account, to: to, subject: subject, updatedUnix: 42) }
}

actor SendGate {
    private var released = false
    private var waiters: [CheckedContinuation<Void, Never>] = []
    func wait() async { if !released { await withCheckedContinuation { waiters.append($0) } } }
    func releaseFirst() async {
        let deadline = ContinuousClock.now + .seconds(2)
        while waiters.isEmpty && ContinuousClock.now < deadline { await Task.yield() }
        precondition(!waiters.isEmpty)
        waiters.removeFirst().resume()
    }
    func release() { released = true; for waiter in waiters { waiter.resume() }; waiters = [] }
}
