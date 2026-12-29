package app.lagommail.android

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import app.lagommail.core.*
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File
import java.time.Instant
import java.util.UUID

internal data class RowPresentation(val row: MailRow) {
    val sender = row.senderName.ifEmpty { row.senderAddress }
    val subject = row.subject.ifEmpty { "(No subject)" }
    val date: Instant = Instant.ofEpochSecond(row.dateUnix)
}
/** The chosen rows after a reload: those still listed, and a conversation whose newest message changed its row id. */
internal fun keptChoice(old: List<MailRow>, new: List<MailRow>, chosen: Set<Long>): Set<Long> {
    val members = old.filter { it.id in chosen }.flatMap { it.messageIds }.toSet()
    return new.filter { it.id in chosen || it.messageIds.any(members::contains) }.map { it.id }.toSet()
}
internal fun draftMessageId(email: String): String =
    "<${UUID.randomUUID().toString().replace("-", "")}@${email.substringAfterLast('@', "localhost")}>"

internal fun safeAttachmentName(filename: String): String {
    val name = filename.replace('\\', '/').substringAfterLast('/').filterNot { it.isISOControl() }
        .trim().take(120).trim()
    return name.takeUnless { it.isEmpty() || it == "." || it == ".." } ?: "attachment"
}

/** Total size above which compose shows a one-line warning; many servers refuse mail near 25 MB. */
internal const val ATTACHMENT_WARNING_BYTES = 20 * 1024 * 1024

internal fun pickedAttachment(name: String?, mimeType: String?, data: ByteArray) =
    SendAttachment(safeAttachmentName(name.orEmpty()), mimeType ?: "application/octet-stream", data)

// Same boundaries as core split_recipients; desktop keeps the unfinished token in its input.
internal fun recipientToken(value: String, recipient: String? = null): String {
    var quoted = false; var escaped = false; var angle = false
    var comments = 0
    var start = 0
    value.forEachIndexed { at, c ->
        if (escaped) { escaped = false; return@forEachIndexed }
        when {
            c == '\\' && (quoted || comments > 0) -> escaped = true
            c == '"' && comments == 0 -> quoted = !quoted
            c == '(' && !quoted -> comments++
            c == ')' && !quoted -> comments = (comments - 1).coerceAtLeast(0)
            c == '<' && !quoted && comments == 0 -> angle = true
            c == '>' && !quoted && comments == 0 -> angle = false
            c in ",;\n\r" && !quoted && !angle && comments == 0 -> start = at + 1
        }
    }
    while (start < value.length && value[start].isWhitespace()) start++
    return if (recipient != null) value.substring(0, start) + recipient + ", " else value.substring(start).trim()
}

internal data class ComposeDraft(
    val account: String, val to: String = "", val cc: String = "", val subject: String = "",
    val body: String = "", val replyTo: Long? = null,
    val id: String = draftMessageId(""),
    val attachments: List<SendAttachment> = emptyList(), val restored: Boolean = false,
    val isReply: Boolean = replyTo != null,
    val title: String = if (replyTo == null) "New message" else "Reply",
    /** Only a mailto link or a saved draft fills Bcc, and then the field shows, as on desktop. */
    val bcc: String = "", val showBcc: Boolean = bcc.isNotEmpty(),
    /** The body a new message starts with, the signature: unchanged, it is not worth a draft. */
    val startBody: String = "",
    /** An HTML original, shown read-only under the editor and sent after the body. Null once removed. */
    val quoted: QuotedMail? = null,
) {
    constructor(reply: ReplyDraft, kind: ComposeKind = ComposeKind.REPLY, email: String = "") : this(
        reply.account, reply.to, reply.cc, reply.subject, reply.body, reply.replyTo, id = draftMessageId(email), attachments = reply.attachments, quoted = reply.quoted,
        title = when (kind) { ComposeKind.REPLY -> "Reply"; ComposeKind.REPLY_ALL -> "Reply all"; ComposeKind.FORWARD -> "Forward" })
    constructor(saved: LocalDraft) : this(saved.account, saved.to, saved.cc, saved.subject, saved.body,
        id = saved.id, attachments = saved.attachments, restored = true, isReply = saved.inReplyTo != null || saved.references.isNotEmpty(),
        title = if (saved.inReplyTo != null || saved.references.isNotEmpty()) "Reply" else "Draft", bcc = saved.bcc, quoted = saved.quoted)
    val hasContent get() = to.isNotEmpty() || cc.isNotEmpty() || bcc.isNotEmpty() || subject.isNotEmpty() || body != startBody || attachments.isNotEmpty()
    val attachmentsTooLarge get() = attachments.sumOf { it.data.size.toLong() } > ATTACHMENT_WARNING_BYTES
}
/** A mailto link or a share from another app, with the shared files. */
internal data class SharedMail(val mail: Mailto, val attachments: List<SendAttachment> = emptyList())

private fun headerText(value: String) = value.map { if (it.isISOControl()) ' ' else it }.joinToString("").trim()

/** `parse` is the core mailto parser; extras fill what the link leaves empty. `null`: not mail to open. */
internal fun sharedMail(action: String?, data: String?, email: List<String>, cc: List<String>, bcc: List<String>,
    subject: String?, text: String?, parse: (String) -> Mailto?): Mailto? {
    val link = when (action) {
        "android.intent.action.SENDTO", "android.intent.action.VIEW" -> parse(data ?: return null) ?: return null
        "android.intent.action.SEND", "android.intent.action.SEND_MULTIPLE" -> Mailto(emptyList(), emptyList(), emptyList(), "", "")
        else -> return null
    }
    // Extras come from any app, so they get the same CRLF rule as mailto headers.
    fun addresses(values: List<String>) = values.map(::headerText).filter { it.isNotEmpty() }
    return Mailto(link.to + addresses(email), link.cc + addresses(cc), link.bcc + addresses(bcc),
        link.subject.ifEmpty { headerText(subject.orEmpty()) },
        link.body.ifEmpty { text.orEmpty().replace("\r\n", "\n").replace('\r', '\n') })
}

/** The link's body sits above the signature. Its Bcc shows in its own field, so a link never adds a hidden recipient unseen. */
internal fun sharedDraft(account: String, email: String, shared: SharedMail, signature: String = "") = ComposeDraft(account,
    shared.mail.to.joinToString(", "), shared.mail.cc.joinToString(", "), shared.mail.subject, shared.mail.body + signature,
    id = draftMessageId(email), attachments = shared.attachments, bcc = shared.mail.bcc.joinToString(", "), startBody = signature)

internal enum class MailAction(val notice: String) { Done("Moved to Done"), Later("Moved to Later"), Delete("Deleted") }
/** Where "New folder" puts its folder; from Move to, the message `move` then moves there, alone or with its conversation. */
internal data class NewFolder(val account: String, val move: Long? = null, val conversation: Boolean = true)

internal class MailModel(
    private val open: suspend () -> LagomCoreInterface,
    private val attachmentDirectory: File,
    private val now: () -> Long = { System.currentTimeMillis() },
    /** Sends the outbox from WorkManager, which outlives a frozen or killed process. */
    private val sendLater: () -> Unit = {},
    /** A demo store (a debug launch or the review account): its accounts have no server or password, so nothing syncs, flags or downloads. */
    val demo: Boolean = false,
    /** The review account opened this demo: adding a real account is refused and Remove account leaves it. */
    val review: Boolean = false,
    private val onPlannerError: (String) -> Unit = {},
) : ViewModel(), SyncProgress {
    var downloadingAttachments by mutableStateOf<Set<Pair<Long, String>>>(emptySet()); private set
    var core: LagomCoreInterface? = null; private set
    var accounts by mutableStateOf<List<MailAccount>>(emptyList()); private set
    var rows by mutableStateOf<List<MailRow>>(emptyList()); private set
    var failures by mutableStateOf<List<SendFailure>>(emptyList()); private set
    var accountId by mutableStateOf<String?>(null); private set
    var mailbox by mutableStateOf(Mailbox.INBOX); private set
    /** A server folder from `folders`; while set, the list shows it instead of `mailbox`. */
    var folder by mutableStateOf<MailFolder?>(null); private set
    /** Every account's own folders: desktop's folder group and its "Move to" targets. */
    var folders by mutableStateOf<List<MailFolder>>(emptyList()); private set
    var emptyingTrash by mutableStateOf(false); private set
    var searchText by mutableStateOf(""); private set
    private var unreadOnlyState by mutableStateOf(false)
    /** The filter hides rows, so a change ends the selection rather than act on rows out of sight. */
    var unreadOnly: Boolean
        get() = unreadOnlyState
        set(value) { if (value != unreadOnlyState) chosen = emptySet(); unreadOnlyState = value }
    /** The search field is open: Search in the app bar opens it, the list's row shows it. */
    var searching by mutableStateOf(false)
    // Trash shows Empty Trash instead of the filter, so it lists everything Empty Trash deletes. A search replaces the
    // filter, so it finds read mail too; the filter comes back with the mailbox. Same on iOS.
    val visibleRows: List<MailRow> get() =
        if (unreadOnly && !(mailbox == Mailbox.TRASH && folder == null) && searchText.isBlank()) rows.filter { it.unread } else rows
    var selectedId by mutableStateOf<Long?>(null); private set
    /** Rows picked for a batch action, by row id: a long press starts it, a tap toggles, an action or Close ends it. */
    var chosen by mutableStateOf<Set<Long>>(emptySet()); private set
    val choosing: Boolean get() = chosen.isNotEmpty()
    val chosenRows: List<MailRow> get() = visibleRows.filter { it.id in chosen }
    fun choose(id: Long) { chosen = if (id in chosen) chosen - id else chosen + id }
    fun endChoosing() { chosen = emptySet() }
    var message by mutableStateOf<MailMessage?>(null); private set
    var messages by mutableStateOf<List<MailMessage>>(emptyList()); private set
    var expandedIds by mutableStateOf<Set<Long>>(emptySet()); private set
    var remoteImagesIds by mutableStateOf<Set<Long>>(emptySet()); private set
    fun loadRemoteImages(id: Long) { if (messages.any { it.row.id == id }) remoteImagesIds += id }
    var hasMore by mutableStateOf(false); private set
    var syncing by mutableStateOf(false); private set
    // Like the desktop: unknown until the first sync ends.
    var syncState by mutableStateOf<SyncState>(if (demo) SyncState.Synced(now() / 1000) else SyncState.Syncing); private set
    var counts by mutableStateOf<List<MailCounts>>(emptyList()); private set
    /** True once a sync with an account has ended, well or not, and false again when no account is left;
     *  until then an empty list is not yet known to be empty. */
    var synced by mutableStateOf(demo); private set
    /** Demo: rows Done, Later, Delete or Move took; they leave in memory only. */
    private var demoHidden = emptySet<Long>()
    private var actingId by mutableStateOf<Long?>(null)
    private var readingIds by mutableStateOf<Set<Long>>(emptySet())
    var creatingFolder by mutableStateOf(false); private set
    private var importingInbox by mutableStateOf(false)
    val folderActionsBusy: Boolean get() = working || (syncing && importingInbox)
    val working: Boolean get() = actingId != null || readingIds.isNotEmpty() || emptyingTrash || creatingFolder
    var sending by mutableStateOf(false); private set
    var loading by mutableStateOf(true); private set
    var error by mutableStateOf<String?>(null)
    var notice by mutableStateOf<String?>(null)
    var undoSendId by mutableStateOf<String?>(null); private set
    private var sendRevision = 0
    /** Sends still inside their Undo window. A newer notice may take Undo away, never the delivery. */
    private var sendsWaiting = 0
    /** What the last Done, Later or Delete changed, while its notice offers Undo. */
    var undoChanges by mutableStateOf<List<MailChange>>(emptyList()); private set
    var drafts by mutableStateOf<List<DraftRow>>(emptyList()); private set
    var showingDrafts by mutableStateOf(false); private set
    var savedDraftIds by mutableStateOf<Set<String>>(emptySet()); private set
    private var draftRevision = 0
    private val draftLock = Mutex()
    private var autosave: Job? = null
    private var endingCompose = false
    private val finishedDrafts = mutableSetOf<String>()
    private var composeRevision = 0
    private var composeDraft by mutableStateOf<ComposeDraft?>(null)
    var draft: ComposeDraft?
        get() = composeDraft
        set(value) {
            val old = composeDraft
            composeRevision++; composeDraft = value
            if (endingCompose || old == value) return
            autosave?.cancel()
            if (value != null && (value.hasContent || old?.hasContent == true || value.id in savedDraftIds)) {
                autosave = perform { delay(500); persist(value) }
            } else if (value == null && old != null) {
                perform { persist(old) }
            }
        }
    var attaching by mutableStateOf(false); private set
    /** Reads picked files off the main thread and adds them to the draft they were picked for. */
    suspend fun attach(read: () -> List<SendAttachment>) {
        val id = draft?.id ?: return
        attaching = true
        try {
            val files = withContext(Dispatchers.IO) { read() }
            draft?.takeIf { it.id == id }?.let { draft = it.copy(attachments = it.attachments + files) }
        } finally { attaching = false }
    }
    fun removeAttachment(index: Int) { draft?.let { draft = it.copy(attachments = it.attachments.filterIndexed { at, _ -> at != index }) } }
    var accountForm by mutableStateOf<AccountForm?>(null)
    /** The open "New folder" dialog. */
    var newFolder by mutableStateOf<NewFolder?>(null)
    private var revision = 0
    private var accountsRevision = 0
    private var appliedRevision = 0
    private var selectionRevision = 0
    private var syncAgain = false
    private var foreground = false
    private var storeClean = false
    private var wake: Job? = null

    /** The Add account form a provider sign-in started from; its redirect closes that form only, not one opened since. */
    var signInForm: AccountForm? = null
    private var redirects = 0
    /** The browser's redirect after a Microsoft sign-in or a Google Calendar grant. The core refuses all but the pending sign-in. */
    fun finishSignIn(redirect: String, planner: PlannerModel) = perform {
        val form = signInForm
        form?.connecting = true
        // Redirects can overlap (two sign-ins started); busy ends with the last one.
        redirects++
        signingIn = true
        try {
            val core = requireNotNull(core)
            val result = core.finishSignIn(redirect)
            signInForm = null
            if (accountForm === form) accountForm = null
            reload()
            val mailOnly = result.account.id.takeIf { result.calendarGrant }
            perform { sync(mailOnlyFor = mailOnly) }
            if (result.calendarGrant) planner.refreshGrant(core, result.account)
        } catch (e: Exception) {
            // The redirect held back the foreground sync; a failed sign-in must not leave mail unsynced.
            perform { sync() }
            throw e
        } finally {
            redirects--
            if (redirects == 0) { form?.connecting = false; signingIn = false }
        }
    }
    /** The redirect and planner refresh keep the grant button busy. */
    var signingIn by mutableStateOf(false); private set
    fun perform(action: suspend () -> Unit) = viewModelScope.launch {
        try { action() } catch (e: CancellationException) { throw e }
        catch (e: Exception) { error = e.mailMessage() }
    }
    suspend fun start() {
        if (core != null) return
        try {
            // Best effort: a stale cache must never block opening mail.
            withContext(Dispatchers.IO) { attachmentDirectory.deleteRecursively() }
            core = open(); reload()
        } finally { loading = false }
    }
    suspend fun openAttachment(messageId: Long, part: MailAttachment): File? {
        val core = core ?: return null
        val key = messageId to part.section
        if (key in downloadingAttachments) return null
        downloadingAttachments += key
        val selection = selectionRevision
        try {
            val data = core.attachment(messageId, part.section)
            val file = withContext(Dispatchers.IO) {
                val directory = File(attachmentDirectory, UUID.randomUUID().toString())
                check(directory.mkdirs()) { "Could not create attachment cache" }
                File(directory, safeAttachmentName(part.filename)).also { it.writeBytes(data) }
            }
            return file.takeIf { selection == selectionRevision }
        } finally { downloadingAttachments -= key }
    }
    suspend fun setForeground(active: Boolean, redirectPending: Boolean = false) {
        foreground = active
        wake?.cancel(); wake = null
        if (active) {
            start(); reload()
            // The consent callback starts its own mail sync.
            if (!redirectPending && !signingIn) sync()
            // The one-time store cleanup after an upgrade, started only while visible; false tries again next start.
            if (foreground && !storeClean) storeClean = try { core?.cleanUpStore() ?: false }
                catch (e: CancellationException) { throw e } catch (e: Exception) { false }
        }
        else if (!sending) draft?.let { persist(it) }
        // Background refresh never sends, so mail inside the Undo window needs its own job.
        if (!active && sendsWaiting > 0) sendLater()
    }
    suspend fun reload(more: Boolean = false) {
        val core = core ?: return
        // Pending reloads may have changed the rows before the pagination offset.
        val append = more && revision == appliedRevision
        val request = ++revision
        try {
            val old = rows
            val offset = if (append) old.size else 0
            val account = accountId
            val box = mailbox
            val open = folder?.id
            val query = searchText.trim()
            val due = core.nextSnooze()
            val accountsRequest = accountsRevision
            val accounts = core.accounts()
            if (accounts.isEmpty()) synced = false
            val counts = core.mailCounts()
            // Every account's: the menu lists them all, and opening one narrows the account.
            val folders = core.folders(null)
            // The folder went from the server: back to the mailbox under it.
            if (open != null && folders.none { it.id == open && (account == null || it.account == account) }) {
                if (request != revision) return
                this.folders = folders
                folder = null
                return reload(more = false)
            }
            val page = mutableListOf<MailRow>()
            val count = maxOf(100, old.size + if (more) 100 else 0) - offset
            var hasMore: Boolean
            do {
                val at = (offset + page.size).toUInt()
                val batch = when {
                    query.isNotEmpty() -> core.search(account, query, 100u, at)
                    open != null -> core.folderMail(open, 100u, at)
                    else -> core.mailbox(account, box, 100u, at)
                }
                page += batch
                hasMore = batch.size == 100
            } while (hasMore && page.size < count)
            val failures = core.sendFailures()
            if (request != revision) return
            // A name saved during this reload wins over the list read before it.
            this.accounts = if (accountsRequest == accountsRevision) accounts
                else accounts.map { new -> this.accounts.firstOrNull { it.id == new.id } ?: new }
            this.counts = counts
            this.folders = folders
            this.failures = failures
            rows = (if (append) old + page else page).distinctBy { it.id }.filter { row -> row.messageIds.none { it in demoHidden } }
            // Against the shown rows, so a row the filter now hides leaves the selection and no empty bar stays.
            if (chosen.isNotEmpty()) chosen = keptChoice(old, visibleRows, chosen)
            this.hasMore = hasMore
            appliedRevision = request
            openPendingShare()
            wake?.cancel()
            wake = if (foreground && due != null) viewModelScope.launch {
                delay(maxOf(1, due * 1000 - now()))
                wake = null
                try { reload() } catch (e: CancellationException) { throw e }
                catch (e: Exception) { error = e.mailMessage() }
            } else null
        } catch (e: CancellationException) { throw e }
        catch (e: Exception) { if (request == revision) throw e }
        val draftRequest = draftRevision
        try {
            val drafts = core.localDrafts()
            if (request != revision || draftRequest != draftRevision) return
            this.drafts = drafts
            savedDraftIds = savedDraftIds + drafts.map { it.id }
        } catch (e: CancellationException) { throw e }
        catch (e: Exception) { if (request == revision) error = e.mailMessage() }
    }
    /** Waits for the store and the accounts; `reload` opens it. */
    private var pendingShare: SharedMail? = null
    suspend fun openShared(shared: SharedMail) { pendingShare = shared; reload() }
    private suspend fun openPendingShare() {
        val shared = pendingShare ?: return
        pendingShare = null
        val account = accountId ?: accounts.firstOrNull()?.id ?: run { error = "Add an account, then open the link again."; return }
        closeCompose(discard = false)
        if (draft != null) { error = "Finish the open message first."; return }
        accountForm = null
        val signature = requireNotNull(core).newMailBody(account)
        if (draft != null) return
        draft = sharedDraft(account, accounts.firstOrNull { it.id == account }?.email.orEmpty(), shared, signature)
    }
    /** A new message from the account, starting with its signature; Email guests fills To and Subject. */
    suspend fun newMessage(account: String, to: String = "", subject: String = "") {
        val core = core ?: return
        if (draft != null) return
        val request = ++composeRevision
        val body = core.newMailBody(account)
        if (request != composeRevision || draft != null) return
        draft = ComposeDraft(account, to, subject = subject, body = body, startBody = body, id = draftMessageId(accounts.firstOrNull { it.id == account }?.email.orEmpty()))
    }
    suspend fun openNotification(target: MailTarget) {
        closeCompose(discard = false)
        accountForm = null
        searchText = ""
        enterScope(target.account, Mailbox.INBOX)
        // Every navigation bumps selectionRevision; never pull the user back after one.
        val selection = selectionRevision
        reload()
        if (selection == selectionRevision) select(target.message)
    }
    /** Today's mail links: the unified Inbox, and the message in it when given, as iOS `openMail`. */
    suspend fun openInbox(id: Long?) {
        if (searchText.isNotEmpty() || accountId != null || mailbox != Mailbox.INBOX || folder != null || showingDrafts) {
            searchText = ""
            enterScope(null, Mailbox.INBOX)
        }
        // Never pull the user back after a navigation during the reload.
        val selection = selectionRevision
        reload()
        if (id != null && selection == selectionRevision) select(id)
    }
    suspend fun changeScope(account: String?, box: Mailbox) {
        enterScope(account, box)
        reload()
    }
    private fun enterScope(account: String?, box: Mailbox) {
        showingDrafts = false
        revision++
        clearSelection()
        chosen = emptySet()
        accountId = account; mailbox = box; folder = null; rows = emptyList(); hasMore = false
    }
    /** Opens a folder of its account, as desktop's folder group does. */
    suspend fun openFolder(open: MailFolder) {
        // Under a folder the mailbox is Inbox, so Drafts and Trash rules never apply to it.
        enterScope(open.account, Mailbox.INBOX)
        searchText = ""
        folder = open
        reload()
    }
    /** The folders a message of `account` can move to: its account's, without the open one. */
    /** Search covers the whole account, so there the open folder is a target too. */
    fun moveTargets(account: String) = folders.filter { it.account == account && (it.id != folder?.id || searchText.isNotEmpty()) }
    suspend fun changeSearch(text: String) {
        if (searchText == text) return
        revision++
        clearSelection()
        chosen = emptySet()
        searchText = text; rows = emptyList(); hasMore = false
        reload()
    }
    fun clearSelection() { selectionRevision++; selectedId = null; message = null; messages = emptyList(); expandedIds = emptySet(); remoteImagesIds = emptySet() }
    suspend fun select(id: Long) {
        val core = core ?: return
        clearSelection()
        val request = selectionRevision
        selectedId = id
        try {
            val loaded = withContext(Dispatchers.IO) { core.conversation(id) }
            if (request != selectionRevision) return
            messages = loaded
            message = loaded.firstOrNull { it.row.id == id } ?: loaded.lastOrNull()
            expandedIds = loaded.filter { it.row.id == id || it.row.unread || it.row.id == loaded.lastOrNull()?.row?.id }.map { it.row.id }.toSet()
            openBodies(loaded.filter { it.row.id in expandedIds }.map { it.row.id }, request) {
                for (item in loaded.filter { it.row.unread }) {
                    if (request != selectionRevision) return@openBodies
                    setRead(item.row.id, true)
                }
            }
        } catch (e: CancellationException) { throw e }
        catch (e: Exception) { if (request == selectionRevision) throw e }
    }
    suspend fun toggleMessage(id: Long) {
        val item = messages.firstOrNull { it.row.id == id } ?: return
        if (id in expandedIds) { expandedIds -= id; return }
        expandedIds += id
        openBodies(listOf(id), selectionRevision) { if (item.row.unread) setRead(id, true) }
    }
    /** Sends the read flags, then downloads missing bodies; a refused flag stops no download.
     *  The core runs one network call at a time, so flags first keeps a slow body from holding them back. */
    private suspend fun openBodies(ids: List<Long>, request: Int, read: suspend () -> Unit) {
        val refused = try { read(); null } catch (e: CancellationException) { throw e } catch (e: Exception) { e }
        for (id in ids) { if (request != selectionRevision) break; loadBody(id, request) }
        refused?.let { throw it }
    }
    /** Sync leaves some bodies out (over 4 MiB, or synced before HTML parts were kept): for mail
     *  without HTML, load_inline fetches the body, at most once per message. */
    private suspend fun loadBody(id: Long, request: Int) {
        val core = core?.takeUnless { demo } ?: return
        val item = messages.firstOrNull { it.row.id == id }?.takeIf { it.htmlBody == null } ?: return
        try {
            val updated = withContext(Dispatchers.IO) { core.loadInline(id); core.message(id) }
            if (request != selectionRevision || (updated.htmlBody == null && updated.textBody == item.textBody)) return
            messages = messages.map { if (it.row.id == id) updated else it }
            if (message?.row?.id == id) message = updated
            // The list snippet changed with the body.
            reload()
        } catch (e: CancellationException) { throw e }
        catch (e: Exception) { if (request == selectionRevision) error = "Could not download this message: ${e.mailMessage()}" }
    }
    suspend fun setRead(id: Long, read: Boolean) {
        val core = core?.takeUnless { demo } ?: return
        if (actingId == id || id in readingIds) return
        readingIds += id
        try {
            core.markRead(id, read)
            if (messages.any { it.row.id == id }) {
                val selection = selectionRevision
                val updated = withContext(Dispatchers.IO) { core.message(id) }
                if (selection == selectionRevision) {
                    messages = messages.map { if (it.row.id == id) updated else it }
                    if (message?.row?.id == id) message = updated
                }
            }
        // Busy until the list shows the flag, so a list action cannot replace the row between members.
        } finally { try { reload() } finally { readingIds -= id } }
    }
    override fun plannerFailed(reason: String) {
        perform { onPlannerError(reason) }
    }

    override fun inboxSynced(complete: Boolean) {
        perform {
            if (syncing) {
                importingInbox = !complete
                reload()
            }
        }
    }

    suspend fun sync(mailOnlyFor: String? = null) {
        val core = core?.takeUnless { demo } ?: return
        if (syncing) { syncAgain = true; return }
        importingInbox = false
        syncing = true
        var account = mailOnlyFor
        try {
            do {
                syncAgain = false
                try {
                    if (account == null) core.syncAllWithProgress(this) else core.syncMailWithProgress(account, this)
                    syncState = SyncState.Synced(now() / 1000)
                } catch (e: CancellationException) { throw e }
                catch (e: Exception) { syncState = SyncState.Failed; error = e.mailMessage() }
                reload()
                if (account != null && accounts.size > 1) syncAgain = true
                account = null
            } while (syncAgain)
        } finally {
            syncing = false
            if (accounts.isNotEmpty()) synced = true
        }
    }
    suspend fun act(action: MailAction, id: Long, conversation: Boolean = true, until: Long? = null) =
        change(id, conversation, action.notice) { core, ids -> run(action, core, ids, until) }
    private suspend fun run(action: MailAction, core: LagomCoreInterface, ids: List<Long>, until: Long?) = when (action) {
        MailAction.Done -> core.done(ids)
        MailAction.Later -> core.later(ids, until ?: core.laterChoices()[1].untilUnix)
        MailAction.Delete -> core.delete(ids)
    }
    /** Done, Later or Delete on every chosen row, with one Undo for them all. */
    suspend fun actChosen(action: MailAction, until: Long? = null) =
        changeChosen(action.notice) { core, ids -> run(action, core, ids, until) }
    /** Moves the chosen rows to a folder; the bar offers one only when they share its account. */
    suspend fun moveChosen(to: MailFolder) {
        if (chosenRows.any { it.account != to.account }) return
        changeChosen("Moved to ${to.path}") { core, ids -> core.moveToFolder(ids, to.id) }
    }
    /** Mark read when any chosen row is unread, else unread, as desktop. Like the list's own read action, no Undo. */
    suspend fun setChosenRead() {
        val core = core?.takeUnless { demo } ?: return
        val rows = chosenRows
        if (rows.isEmpty() || working) return
        val read = rows.any { it.unread }
        val ids = rows.flatMap { it.messageIds }
        chosen = emptySet()
        readingIds += ids
        try {
            for (id in ids) core.markRead(id, read)
        } finally {
            try {
                // An open conversation shows the new flags too.
                val selection = selectionRevision
                val updated = messages.filter { it.row.id in ids }.associate { it.row.id to withContext(Dispatchers.IO) { core.message(it.row.id) } }
                // Merged into the list as it is now: a body that loaded meanwhile stays.
                if (selection == selectionRevision) {
                    messages = messages.map { updated[it.row.id] ?: it }
                    message = message?.let { updated[it.row.id] ?: it }
                }
            // Busy until the list shows the flags, as for one row.
            } finally { try { reload() } finally { readingIds -= ids.toSet() } }
        }
    }
    private suspend fun changeChosen(text: String, run: suspend (LagomCoreInterface, List<Long>) -> List<MailChange>) {
        val rows = chosenRows
        if (rows.isEmpty() || folderActionsBusy) return
        chosen = emptySet()
        // One call per row: the core drops Undo for a call's moved members when a later one fails, so a refusal
        // costs at most its own conversation's Undo, as for one row, and other rows and accounts keep theirs.
        change(rows.map { it.messageIds }, text, run)
    }
    /** "Move to" a folder of the message's account, with Undo like Done. */
    suspend fun move(id: Long, to: MailFolder, conversation: Boolean = true) =
        change(id, conversation, "Moved to ${to.path}") { core, ids -> core.moveToFolder(ids, to.id) }
    /** List read and unread, as on iOS: the whole visible conversation follows the row. */
    suspend fun setRead(row: MailRow) { for (id in row.messageIds) setRead(id, row.unread) }
    private suspend fun change(id: Long, conversation: Boolean, text: String, run: suspend (LagomCoreInterface, List<Long>) -> List<MailChange>) {
        // A conversation opened outside the loaded rows (from a notification) takes its loaded messages.
        val ids = if (conversation) rows.firstOrNull { id in it.messageIds }?.messageIds
            ?: messages.map { it.row.id }.takeIf { id in it } ?: listOf(id) else listOf(id)
        change(listOf(ids), text, run)
    }
    /** Runs the action once per group and offers one Undo for every change; the first refusal is thrown after. */
    private suspend fun change(groups: List<List<Long>>, text: String, run: suspend (LagomCoreInterface, List<Long>) -> List<MailChange>) {
        val core = core ?: return
        if (folderActionsBusy) return
        val ids = groups.flatten()
        actingId = ids.firstOrNull() ?: return
        try {
            var failure: Exception? = null
            val moved = mutableListOf<Long>()
            val changes = if (demo) {
                // The fixture store has no server: the row leaves in memory, and Undo brings it back, as on desktop.
                demoHidden = demoHidden + ids
                moved += ids
                ids.map { MailChange(it, "", "", 0, 0, null) }
            } else groups.flatMap { group ->
                try { run(core, group).also { moved += group } } catch (e: CancellationException) { throw e }
                catch (e: Exception) { if (failure == null) failure = e; emptyList() }
            }
            if (changes.isEmpty()) failure?.let { throw it }
            // A refused row's open conversation stays open.
            if (selectedId in moved || messages.any { it.row.id in moved }) clearSelection()
            offerUndo(changes, text)
            failure?.let { throw it }
        // Busy until the list shows the result, so a swiped row never comes back before it leaves.
        } finally { try { reload() } finally { actingId = null } }
    }
    /** The newest action owns the notice, so its Undo replaces an older one, also Undo send. */
    private fun offerUndo(changes: List<MailChange>, text: String) {
        if (changes.isEmpty()) return
        sendRevision++
        undoSendId = null
        undoChanges = changes
        notice = text
        // The same 5 s window as Undo send.
        perform {
            delay(5000)
            if (undoChanges === changes) { undoChanges = emptyList(); notice = null }
        }
    }
    /** Desktop's "New folder". Core checks the name as desktop does; a refusal throws its words, and the dialog stays. */
    /** Busy until the folder exists, so Move to's move into it runs next, before any other action. */
    suspend fun createFolder(request: NewFolder, name: String) {
        val core = core ?: return
        if (folderActionsBusy) return
        creatingFolder = true
        val folder = try {
            core.createFolder(request.account, name).also {
                // A new reload: one in flight read the folder list before this folder existed.
                reload()
                if (folders.none { f -> f.id == it.id }) folders = folders + it
            }
        } finally { creatingFolder = false }
        if (newFolder == request) newFolder = null
        request.move?.let { move(it, folder, request.conversation) }
    }
    /** Only after the person confirmed: the scope's Trash is deleted for good on the server. */
    suspend fun emptyTrash() {
        val core = core ?: return
        if (mailbox != Mailbox.TRASH || folder != null || folderActionsBusy) return
        emptyingTrash = true
        // Undo could only point at mail that is gone now.
        if (undoChanges.isNotEmpty()) { undoChanges = emptyList(); notice = null }
        clearSelection()
        try { core.emptyTrash(accountId) } finally { emptyingTrash = false; reload() }
    }
    suspend fun setNickname(account: MailAccount, nickname: String) {
        val saved = core?.setAccountNickname(account.id, nickname) ?: return
        accountsRevision++
        accounts = accounts.map { if (it.id == saved.id) saved else it }
    }
    /** "Your name" on desktop. An empty name falls back to the address. */
    suspend fun setName(account: MailAccount, name: String) {
        val saved = core?.setAccountName(account.id, name) ?: return
        accountsRevision++
        accounts = accounts.map { if (it.id == saved.id) saved else it }
    }
    /** Undo for the last Done, Later, Delete or Move: each message goes back where it was. */
    suspend fun undoAction() {
        val core = core ?: return
        val changes = undoChanges
        if (changes.isEmpty() || folderActionsBusy) return
        undoChanges = emptyList()
        notice = null
        actingId = changes.first().id
        if (demo) { demoHidden = demoHidden - changes.map { it.id }.toSet(); try { reload() } finally { actingId = null }; return }
        try {
            // Per account: the core stops at its first failure, and one account out of reach must not keep a batch's others.
            var failure: Exception? = null
            for (account in changes.groupBy { it.account }.values) {
                try { core.undo(account) } catch (e: CancellationException) { throw e } catch (e: Exception) { if (failure == null) failure = e }
            }
            failure?.let { throw it }
        } finally { try { reload() } finally { actingId = null } }
    }
    /** The reading view's "Unsubscribe from …" line: the run in progress, and what finished this session. */
    var unsubscribingId by mutableStateOf<Long?>(null); private set
    var unsubscribedIds by mutableStateOf<Set<Long>>(emptySet()); private set
    /** Only after the person confirmed. A web page is the screen's to open; the core never fetches it. */
    suspend fun unsubscribe(id: Long) {
        val core = core ?: return
        if (unsubscribingId != null) return
        unsubscribingId = id
        try {
            core.unsubscribe(id)
            unsubscribedIds += id
        } finally { unsubscribingId = null }
    }
    /** The core's words for the removal question: they name the drafts and sends only this device has. If the count
     *  fails, the words still warn. */
    suspend fun removalNote(account: MailAccount): String {
        val core = core ?: return "Your mail stays with your provider."
        return try { core.removalNote(account.id) }
            catch (cancelled: kotlinx.coroutines.CancellationException) { throw cancelled }
            catch (_: Exception) { "Your mail stays with your provider. Removing the account also deletes its drafts and unsent messages in lagom." }
    }
    suspend fun remove(account: MailAccount) {
        core?.removeAccount(account.id)
        changeScope(if (accountId == account.id) null else accountId, mailbox)
    }
    suspend fun reply(id: Long, kind: ComposeKind = ComposeKind.REPLY) {
        val core = core ?: return
        if (draft != null) return
        val request = ++composeRevision
        val selection = selectionRevision
        // Like desktop R: only a plain reply reuses its saved draft.
        val saved = if (kind == ComposeKind.REPLY) core.savedReply(id) else null
        val prepared = if (saved != null) ComposeDraft(saved) else {
            val reply = core.composeDraft(id, kind)
            ComposeDraft(reply, kind, accounts.firstOrNull { it.id == reply.account }?.email.orEmpty())
        }
        if (request == composeRevision && selection == selectionRevision) {
            if (saved != null) { savedDraftIds = savedDraftIds + saved.id; finishedDrafts.remove(saved.id) }
            draft = prepared
        }
    }
    suspend fun showDrafts() {
        clearSelection()
        chosen = emptySet()
        showingDrafts = true
        folder = null
        reload()
    }
    suspend fun openDraft(row: DraftRow) = draftLock.withLock {
        val core = core ?: return@withLock
        if (draft != null) return@withLock
        val saved = try { core.localDraft(row.id) } catch (e: MailException.NotFound) {
            draftRevision++
            drafts = drafts.filterNot { it.id == row.id }
            savedDraftIds = savedDraftIds - row.id
            return@withLock
        }
        if (draft != null) return@withLock
        savedDraftIds = savedDraftIds + saved.id
        finishedDrafts.remove(saved.id)
        draft = ComposeDraft(saved)
    }
    private suspend fun persist(snapshot: ComposeDraft) = draftLock.withLock {
        val core = core ?: return@withLock
        if (snapshot.id in finishedDrafts || (!snapshot.hasContent && snapshot.id !in savedDraftIds)) return@withLock
        // Rust may finish a write after coroutine cancellation; keep the lock until it completes.
        withContext(NonCancellable) {
            try {
                val saved = core.saveDraft(snapshot.id, snapshot.account, snapshot.to, snapshot.cc, snapshot.bcc, snapshot.subject,
                    snapshot.body, snapshot.replyTo, snapshot.attachments, snapshot.quoted)
                draftRevision++
                savedDraftIds = savedDraftIds + saved.id
                drafts = listOf(saved) + drafts.filterNot { it.id == saved.id }
            } catch (e: Exception) {
                if (draft == null && snapshot.id !in finishedDrafts) {
                    endingCompose = true
                    draft = snapshot
                    endingCompose = false
                }
                throw e
            }
        }
    }
    suspend fun changeComposeAccount(account: String) {
        val core = core ?: return
        val old = draft ?: return
        if (sending || old.isReply || old.restored || old.account == account) return
        sending = true
        try {
            autosave?.cancelAndJoin()
            draftLock.withLock {
                withContext(NonCancellable) {
                    var replacement = old.copy(id = draftMessageId(accounts.firstOrNull { it.id == account }?.email.orEmpty()), account = account)
                    // An untouched body is the old account's signature; the new account brings its own.
                    if (old.body == old.startBody) core.newMailBody(account).let { replacement = replacement.copy(body = it, startBody = it) }
                    if (old.hasContent || old.id in savedDraftIds) {
                        // Save the replacement first so a failed account change cannot lose the original.
                        val saved = core.saveDraft(replacement.id, account, old.to, old.cc, old.bcc, old.subject, replacement.body, null, old.attachments, old.quoted)
                        draftRevision++
                        drafts = listOf(saved) + drafts
                        savedDraftIds = savedDraftIds + saved.id
                        core.deleteDraft(old.id)
                    }
                    draftRevision++
                    drafts = drafts.filterNot { it.id == old.id }
                    savedDraftIds = savedDraftIds - old.id
                    finishedDrafts += old.id
                    endingCompose = true
                    draft = replacement
                    endingCompose = false
                }
            }
        } finally { sending = false }
    }
    suspend fun closeCompose(discard: Boolean) {
        val core = core ?: return
        val snapshot = draft ?: return
        if (sending) return
        sending = true
        try {
            autosave?.cancelAndJoin()
            if (!discard) persist(snapshot)
            draftLock.withLock {
                withContext(NonCancellable) {
                    if (discard) {
                        core.deleteDraft(snapshot.id)
                        draftRevision++
                        drafts = drafts.filterNot { it.id == snapshot.id }
                        savedDraftIds = savedDraftIds - snapshot.id
                    }
                    finishCompose(snapshot.id)
                }
            }
        } finally { sending = false }
    }
    private fun finishCompose(id: String) {
        finishedDrafts += id
        endingCompose = true
        draft = null
        endingCompose = false
    }
    suspend fun send() {
        val core = core ?: return
        val snapshot = draft ?: return
        if (sending) return
        sending = true
        try {
            autosave?.cancelAndJoin()
            persist(snapshot)
            draftLock.withLock {
                withContext(NonCancellable) {
                    core.sendDraft(snapshot.id)
                    draftRevision++
                    drafts = drafts.filterNot { it.id == snapshot.id }
                    savedDraftIds = savedDraftIds - snapshot.id
                    finishCompose(snapshot.id)
                    val request = ++sendRevision
                    undoChanges = emptyList()
                    undoSendId = snapshot.id
                    notice = "Sending…"
                    sendsWaiting++
                    perform {
                        try { delay(5000) } finally { sendsWaiting-- }
                        if (sendRevision == request && undoSendId == snapshot.id) { undoSendId = null; notice = null }
                        if (foreground) sync() else sendLater()
                    }
                }
            }
        } finally { sending = false }
    }
    suspend fun undoSend() {
        val core = core ?: return
        val id = undoSendId ?: return
        if (sending || draft != null) return
        sending = true
        try {
            draftLock.withLock {
                withContext(NonCancellable) {
                    if (core.undoSend(id)) {
                        draftRevision++
                        val saved = core.localDraft(id)
                        savedDraftIds = savedDraftIds + id
                        finishedDrafts.remove(id)
                        if (draft == null) draft = ComposeDraft(saved)
                        notice = null
                    } else { notice = "Already sent" }
                    if (undoSendId == id) undoSendId = null
                }
            }
        } finally { sending = false }
    }
}

internal fun Exception.mailMessage(): String = when (this) {
    is MailException.Failed -> reason
    is MailException.NotFound -> "It is no longer here."
    else -> message?.takeIf { it.isNotBlank() } ?: "Something went wrong. Try again."
}
