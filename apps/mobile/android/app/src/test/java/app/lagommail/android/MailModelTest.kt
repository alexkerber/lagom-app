package app.lagommail.android

import app.lagommail.core.*
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.async
import kotlinx.coroutines.test.*
import org.junit.After
import org.junit.Assert.*
import org.junit.Before
import org.junit.Test
import org.junit.Rule
import org.junit.rules.TemporaryFolder
import java.io.File
import java.util.UUID

@OptIn(ExperimentalCoroutinesApi::class)
class MailModelTest {
    @get:Rule val temporary = TemporaryFolder()
    private val dispatcher = StandardTestDispatcher()
    @Before fun setup() { Dispatchers.setMain(dispatcher) }
    @After fun teardown() { Dispatchers.resetMain() }
    private var sendLaters = 0
    private fun model(core: FakeCore, now: () -> Long = { 0 }) = MailModel(
        open = { core }, attachmentDirectory = File(temporary.newFolder(), "attachments"), now = now, sendLater = { sendLaters++ })

    @Test fun syncStatusTracksFailureAndSuccessfulCompletionTime() = runTest(dispatcher) {
        val core = FakeCore()
        val model = model(core, now = { 1_700_000_000_000 })
        assertEquals(SyncState.Syncing, model.syncState)
        model.start()
        assertEquals(core.mailCounts(), model.counts)
        assertEquals(SyncState.Syncing, model.syncState)
        model.sync()
        assertEquals(SyncState.Synced(1_700_000_000), model.syncState)
        core.rejectSync = true
        model.sync()
        assertEquals(SyncState.Failed, model.syncState)
        model.error = null
        assertEquals(SyncState.Failed, model.syncState)
        core.rejectSync = false
        model.sync()
        assertEquals(SyncState.Synced(1_700_000_000), model.syncState)
        assertFalse(model.syncing)
    }

    @Test fun firstSyncNeedsAnAccountAndStartsOverWhenTheLastIsRemoved() = runTest(dispatcher) {
        val core = FakeCore().apply { noAccounts = true }
        val model = model(core)
        model.start()
        model.sync()
        assertFalse("a pass with no account says nothing about the next one", model.synced)
        core.noAccounts = false
        model.sync()
        assertTrue(model.synced)
        core.noAccounts = true
        model.reload()
        assertFalse(model.synced)
    }

    @Test fun signInRedirectIsOnlyOurSchemesOnAViewIntent() {
        val (view, app) = "android.intent.action.VIEW" to "com.example.app"
        val google = "com.googleusercontent.apps.123-abc:/oauth2redirect?code=c&state=s"
        val microsoft = "msauth.com.example.app://auth?code=c&state=s"
        assertEquals(google, signInRedirect(view, google, app))
        assertEquals(microsoft, signInRedirect(view, microsoft, app))
        for (other in listOf("https://example.test/?code=c&state=s", "msauth.com.example.app.evil://auth?code=c&state=s",
            "msauth.other.app://auth?code=c&state=s", "lagom://auth?code=c&state=s", ""))
            assertNull(other, signInRedirect(view, other, app))
        assertNull(signInRedirect("android.intent.action.MAIN", google, app))
        assertNull(signInRedirect(null, google, app))
        assertNull(signInRedirect(view, null, app))
    }

    @Test fun finishedSignInClosesTheFormAndARefusedRedirectKeepsIt() = runTest(dispatcher) {
        val core = FakeCore(); val model = model(core); model.start()
        val form = AccountForm(); model.accountForm = form; model.signInForm = form
        model.finishSignIn("msauth.com.example.app://auth?code=c&state=guess", PlannerModel()); runCurrent()
        assertEquals("Sign-in was interrupted. Try again.", model.error)
        assertSame(form, model.accountForm); assertFalse(form.connecting)
        assertTrue(core.redirects.isEmpty())
        val syncs = core.syncs
        model.finishSignIn("msauth.com.example.app://auth?code=c&state=pending", PlannerModel()); runCurrent()
        assertNull(model.accountForm); assertFalse(form.connecting)
        assertEquals(1, core.redirects.size); assertEquals(syncs + 1, core.syncs)
    }

    @Test fun calendarGrantReloadsPlannerBeforeMailSyncFinishes() = runTest(dispatcher) {
        val core = FakeCore()
        core.calendarGrant = true
        val model = model(core)
        val planner = PlannerModel()
        val google = CompletableDeferred<Unit>(); core.googleGate = google
        val mail = CompletableDeferred<Unit>(); core.syncGate = mail
        model.setForeground(true, redirectPending = true)
        assertEquals(0, core.syncs)
        model.finishSignIn("com.googleusercontent.apps.fixture:/oauth2redirect?state=pending", planner); runCurrent()
        assertEquals(listOf("fixture"), core.googleSyncs)
        assertEquals(listOf("fixture"), core.mailOnlySyncs)
        assertTrue(model.signingIn)
        model.setForeground(true)
        assertEquals(1, core.syncs)
        core.otherAccounts = listOf(MailAccount("other", "other@example.test", "Other"))
        core.todoLists += TodoList(2, "My Tasks", false)
        google.complete(Unit); runCurrent()
        assertTrue(planner.lists.any { it.name == "My Tasks" })
        assertNotNull(planner.today)
        assertFalse(model.signingIn)
        assertTrue(model.syncing)
        mail.complete(Unit); runCurrent()
        assertEquals("the held-back foreground pass also syncs the other account", 2, core.syncs)
        assertEquals(1, core.mailOnlySyncs.size)
    }

    @Test fun declinedPlannerGrantReleasesFormWhileMailIsSyncing() = runTest(dispatcher) {
        val core = FakeCore()
        val mail = CompletableDeferred<Unit>(); core.syncGate = mail
        val model = model(core); model.start()
        val form = AccountForm(); model.accountForm = form; model.signInForm = form
        model.finishSignIn("com.googleusercontent.apps.fixture:/oauth2redirect?state=pending", PlannerModel())
        runCurrent()
        assertFalse(model.signingIn)
        assertFalse(form.connecting)
        assertTrue(model.syncing)
        assertTrue(core.googleSyncs.isEmpty())
        mail.complete(Unit); runCurrent()
    }

    @Test fun plannerSyncReportsEachAccountFailureOnce() = runTest(dispatcher) {
        val planner = PlannerModel()
        val model = MailModel(open = { FakeCore() }, attachmentDirectory = temporary.newFolder(), onPlannerError = planner::reportSyncError)
        val reason = "Google Calendar and Tasks for one@example.test: sign in again"
        model.plannerFailed(reason); runCurrent()
        assertEquals(reason, planner.error)
        assertNull(model.error)
        planner.error = null
        model.plannerFailed(reason); runCurrent()
        assertNull(planner.error)
        val other = reason.replace("one@", "two@")
        model.plannerFailed(other); runCurrent()
        assertEquals(other, planner.error)
    }

    @Test fun failedPlannerRefreshShowsErrorAndStartsMail() = runTest(dispatcher) {
        val core = FakeCore()
        core.calendarGrant = true
        core.googleGate = CompletableDeferred<Unit>().apply { completeExceptionally(IllegalStateException("Planner unavailable")) }
        core.syncGate = CompletableDeferred()
        val planner = PlannerModel()
        val model = MailModel(open = { core }, attachmentDirectory = temporary.newFolder(), onPlannerError = planner::reportSyncError)
        model.start()
        model.finishSignIn("com.googleusercontent.apps.fixture:/oauth2redirect?state=pending", planner); runCurrent()
        val reason = "Google Calendar and Tasks for fixture@example.test: Planner unavailable"
        assertEquals(reason, planner.error)
        planner.error = null
        model.plannerFailed(reason); runCurrent()
        assertNull(planner.error)
        assertFalse(model.signingIn)
        assertEquals(1, core.syncs)
        core.syncGate?.complete(Unit); runCurrent()

        planner.refreshGrant(core, core.accounts().single())
        assertEquals(reason, planner.error)
    }

    @Test fun signInRedirectLeavesAFormOpenedSinceOpen() = runTest(dispatcher) {
        val core = FakeCore(); val model = model(core); model.start()
        val list = AccountForm(choosing = true); model.accountForm = list; model.signInForm = list
        // Fastmail opened while Google's page was still in the browser.
        val typed = AccountForm(fromList = true).apply { email = "me@fastmail.example" }; model.accountForm = typed
        model.finishSignIn("msauth.com.example.app://auth?code=c&state=pending", PlannerModel()); runCurrent()
        assertSame(typed, model.accountForm); assertEquals("me@fastmail.example", typed.email)
    }

    @Test fun undoRestoresDraftAndExpirySyncsOnlyInForeground() = runTest(dispatcher) {
        val core = FakeCore(); val model = model(core); model.setForeground(true)
        val initialSyncs = core.syncs
        val draft = ComposeDraft("fixture", to = "to@example.test", body = "keep edits",
            attachments = listOf(SendAttachment("a.bin", "application/octet-stream", byteArrayOf(1, 2))))
        model.draft = draft; model.send(); runCurrent()
        assertEquals("Sending…", model.notice); assertEquals(draft.id, model.undoSendId)
        advanceTimeBy(4999); runCurrent()
        assertEquals(initialSyncs, core.syncs)
        model.undoSend()
        assertEquals(draft.id, model.draft?.id); assertEquals(draft.body, model.draft?.body)
        assertEquals(draft.attachments, model.draft?.attachments); assertNull(model.undoSendId)
        advanceTimeBy(1); runCurrent()
        assertEquals(initialSyncs + 1, core.syncs)
        model.send(); runCurrent(); core.queued.clear(); model.undoSend()
        assertEquals("Already sent", model.notice); assertNull(model.draft)
        // "Already sent" can mean mid-delivery: a send still in its window goes to WorkManager on leaving.
        model.setForeground(false)
        assertEquals(1, sendLaters)
        advanceTimeBy(5000); runCurrent()
        assertEquals(initialSyncs + 1, core.syncs); assertEquals(2, sendLaters)
        model.setForeground(true)
        assertEquals(initialSyncs + 2, core.syncs)
        model.draft = draft.copy(id = "next"); model.send(); runCurrent()
        advanceTimeBy(5000); runCurrent()
        assertNull(model.undoSendId); assertNull(model.notice)
        assertEquals(initialSyncs + 3, core.syncs)
    }

    @Test fun sharedMailWaitsForTheStoreThenOpensANewDraft() = runTest(dispatcher) {
        val core = FakeCore(); val model = model(core)
        val shared = SharedMail(Mailto(listOf("a@example.test"), listOf("c@example.test"), listOf("hidden@example.test"), "Hi", "Body"))
        model.openShared(shared)
        assertNull(model.draft)
        model.setForeground(true)
        assertEquals("fixture", model.draft?.account)
        assertEquals("a@example.test", model.draft?.to); assertEquals("c@example.test", model.draft?.cc)
        assertEquals("Hi", model.draft?.subject); assertEquals("Body\n\n-- \nFixture team", model.draft?.body)
        assertEquals("hidden@example.test", model.draft?.bcc); assertEquals(true, model.draft?.showBcc); assertNull(model.notice)
        val opened = model.draft?.id
        model.reload()
        assertEquals("a later reload must not open the link again", opened, model.draft?.id)
    }

    @Test fun leavingInsideUndoWindowHandsSendToWorkManager() = runTest(dispatcher) {
        val core = FakeCore(); val model = model(core); model.setForeground(true)
        model.draft = ComposeDraft("fixture", to = "to@example.test", body = "leave now"); model.send(); runCurrent()
        model.setForeground(false)
        assertEquals(1, sendLaters)
        model.setForeground(true); model.setForeground(false)
        assertEquals(2, sendLaters)
    }

    @Test fun resendingRestoredDraftGetsItsOwnFullUndoWindow() = runTest(dispatcher) {
        val core = FakeCore(); val model = model(core); model.setForeground(true)
        model.draft = ComposeDraft("fixture", to = "to@example.test", body = "same Message-ID")
        model.send(); runCurrent()
        advanceTimeBy(1000); model.undoSend()
        val id = model.draft!!.id
        model.send(); runCurrent()
        advanceTimeBy(4000); runCurrent()
        assertEquals(id, model.undoSendId); assertEquals("Sending…", model.notice)
        advanceTimeBy(1000); runCurrent()
        assertNull(model.undoSendId); assertNull(model.notice)
    }

    @Test fun undoPreservesAnEditorOpenedDuringRestoration() = runTest(dispatcher) {
        val core = FakeCore(); val model = model(core); model.start()
        val original = ComposeDraft("fixture", to = "to@example.test", body = "original")
        model.draft = original; model.send()
        val newer = ComposeDraft("fixture", body = "new editor")
        core.onRestore = { model.draft = newer }
        model.undoSend()
        assertEquals(newer, model.draft)
        assertEquals(original.body, core.saved[original.id]?.body)
        core.onRestore = null
    }

    @Test fun demoActionsStayInMemoryAndUndoBringsTheRowBack() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1), row(2)) }
        val model = MailModel(open = { core }, attachmentDirectory = File(temporary.newFolder(), "attachments"), now = { 0 },
            sendLater = { sendLaters++ }, demo = true)
        model.start()
        model.act(MailAction.Delete, 2)
        assertEquals("Deleted", model.notice); assertEquals(listOf(1L), model.rows.map { it.id })
        assertTrue(core.deleted.isEmpty()); assertEquals(2, core.mail.size)
        model.undoAction()
        assertTrue(core.undone.isEmpty()); assertNull(model.notice)
        assertEquals(listOf(1L, 2L), model.rows.map { it.id })
    }

    @Test fun doneOffersUndoForFiveSecondsAndUndoHandsBackTheChanges() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1), row(2)) }; val model = model(core); model.start()
        model.act(MailAction.Done, 2)
        assertEquals("Moved to Done", model.notice); assertEquals(listOf(core.change(2)), model.undoChanges)
        assertEquals(listOf(1L), model.rows.map { it.id })
        model.undoAction()
        assertEquals(listOf(core.change(2)), core.undone); assertTrue(model.undoChanges.isEmpty()); assertNull(model.notice)
        assertEquals(listOf(1L, 2L), model.rows.map { it.id })
        model.act(MailAction.Delete, 1); runCurrent()
        assertEquals("Deleted", model.notice)
        advanceTimeBy(5000); runCurrent()
        assertNull(model.notice); assertTrue(model.undoChanges.isEmpty())
        model.undoAction()
        assertEquals(1, core.undone.size)
        // The newest action owns the notice: Done after Send replaces Undo send.
        model.draft = ComposeDraft("fixture", to = "to@example.test", body = "b"); model.send(); runCurrent()
        assertNotNull(model.undoSendId)
        model.act(MailAction.Later, 2)
        assertNull(model.undoSendId); assertEquals("Moved to Later", model.notice)
        // Undo send is gone, but leaving still hands the waiting send to WorkManager.
        model.setForeground(false)
        assertEquals(1, sendLaters)
    }

    @Test fun newMessageStartsWithTheSignatureAndAnUntouchedOneIsNoDraft() = runTest(dispatcher) {
        val core = FakeCore(); val model = model(core); model.start()
        model.newMessage("fixture")
        val draft = model.draft!!
        assertEquals("\n\n-- \nFixture team", draft.body); assertFalse(draft.hasContent)
        model.draft = null; runCurrent()
        assertEquals(0, core.saveCalls)
        model.newMessage("other")
        assertEquals("", model.draft?.body)
        model.changeComposeAccount("fixture")
        assertEquals("\n\n-- \nFixture team", model.draft?.body)
        model.draft = model.draft!!.copy(body = "Hello"); model.changeComposeAccount("other")
        assertEquals("Hello", model.draft?.body)
    }

    @Test fun laterUsesEveryCoreChoiceAndTomorrowForSwipe() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1)) }; val model = model(core); model.start()
        for (choice in core.laterChoices()) {
            model.act(MailAction.Later, 1, until = choice.untilUnix)
            assertEquals(listOf(1L) to choice.untilUnix, core.snoozed)
        }
        model.act(MailAction.Later, 1)
        assertEquals(listOf(1L) to 86_400L, core.snoozed)
    }

    @Test fun unsubscribeMarksOnlyWhatTheCoreConfirmed() = runTest(dispatcher) {
        val core = FakeCore(); val model = model(core); model.start()
        model.unsubscribe(1)
        assertEquals(listOf(1L), core.unsubscribed)
        assertEquals(setOf(1L), model.unsubscribedIds)
        model.perform { model.unsubscribe(2) }.join()
        assertEquals(setOf(1L), model.unsubscribedIds)
        assertEquals("the list could not be reached", model.error)
        assertEquals(null, model.unsubscribingId)
    }

    @Test fun conversationExpansionReadStateAndRemoteConsentArePerMessage() = runTest(dispatcher) {
        val core = FakeCore().apply {
            mail = listOf(row(1), row(2, unread = true), row(3))
            conversationIds = listOf(1, 2, 3)
        }
        val model = model(core); model.start(); model.select(3)
        assertEquals(listOf(1L, 2L, 3L), model.messages.map { it.row.id })
        assertEquals(setOf(2L, 3L), model.expandedIds)
        assertEquals(listOf(2L to true), core.readCalls)
        assertFalse(model.messages[1].row.unread)
        model.loadRemoteImages(2)
        model.toggleMessage(2)
        assertEquals(setOf(3L), model.expandedIds)
        model.setRead(2, false); model.toggleMessage(2)
        assertFalse(model.messages[1].row.unread)
        assertEquals(setOf(2L), model.remoteImagesIds)
        model.toggleMessage(1)
        assertEquals(setOf(1L, 2L, 3L), model.expandedIds)
        assertEquals(listOf(2L to true, 2L to false, 2L to true), core.readCalls)
        model.reply(1, ComposeKind.REPLY_ALL)
        assertEquals(1L, model.draft?.replyTo)
        model.clearSelection()
        assertTrue(model.messages.isEmpty()); assertTrue(model.expandedIds.isEmpty()); assertTrue(model.remoteImagesIds.isEmpty())
    }
    @Test fun openingABodySyncLeftOutDownloadsItOnceAndShowsTheHtml() = runTest(dispatcher) {
        val core = FakeCore().apply {
            mail = listOf(row(1))
            bodies[1] = "The text of this message is larger than 4 MiB and was not downloaded." to null
            rejectInline = true
        }
        val model = model(core); model.start(); model.select(1)
        assertEquals("Could not download this message: Fixture fetch refused", model.error)
        assertNull(model.message!!.htmlBody)
        core.rejectInline = false
        core.fetched[1] = "Full text" to "<p>Full text</p>"
        model.select(1)
        assertEquals("<p>Full text</p>", model.message!!.htmlBody)
        assertEquals("Full text", model.messages.single().textBody)
        // One fetch per open: refreshing the reading view does not ask again, and HTML mail never asks.
        model.select(1)
        assertEquals(listOf(1L, 1L), core.inlineCalls)
        // A refused read flag does not keep the body out.
        core.mail = listOf(row(1), row(2, unread = true))
        core.bodies[2] = "Not downloaded" to null
        core.fetched[2] = "Second" to "<p>Second</p>"
        core.rejectRead = true
        try { model.select(2); fail("expected refusal") } catch (_: IllegalStateException) { }
        assertEquals("<p>Second</p>", model.message!!.htmlBody)
    }
    @Test fun readFlagsDoNotWaitForBodyDownloads() = runTest(dispatcher) {
        val core = FakeCore().apply {
            mail = listOf(row(1, unread = true), row(2, unread = true))
            conversationIds = listOf(1, 2)
            bodies[1] = "Not downloaded" to null
            bodies[2] = "Not downloaded" to null
            fetched[1] = "First" to "<p>First</p>"
            inlineGate = CompletableDeferred()
        }
        val model = model(core); model.start()
        val selection = async { model.select(1) }
        // The read refresh hops to the IO pool; bounded so a regression fails instead of hanging.
        repeat(5_000) { if (core.readCalls.size < 2) { runCurrent(); Thread.sleep(1) } }
        assertEquals(listOf(1L to true, 2L to true), core.readCalls)
        assertTrue(selection.isActive)
        core.inlineGate!!.complete(Unit); selection.await()
        assertEquals("<p>First</p>", model.messages.first().htmlBody)
        assertEquals(listOf(1L, 2L), core.inlineCalls)
        // The core runs one network call at a time: every flag went out before the first download.
        assertEquals(listOf(2, 2), core.readsBeforeInline)
    }
    @Test fun listActionsUseVisibleThreadMembers() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(3).copy(messageCount = 2u, messageIds = listOf(3, 1))) }
        val model = model(core); model.start()
        model.act(MailAction.Later, 3)
        assertEquals(listOf(3L, 1L) to 86_400L, core.snoozed)
        model.act(MailAction.Delete, 3)
        assertEquals(listOf(3L, 1L), core.deleted)
    }

    @Test fun selectedThreadActionSurvivesRepresentativeChange() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1), row(3)) }
        val model = model(core); model.start(); model.select(1)
        core.mail = listOf(row(2).copy(messageCount = 2u, messageIds = listOf(2, 1)), row(3))
        model.sync()
        assertEquals(1L, model.selectedId)
        assertEquals(listOf(2L, 3L), model.rows.map { it.id })
        model.act(MailAction.Done, model.selectedId!!)
        assertEquals(listOf(3L), core.mail.map { it.id })
        assertNull(model.selectedId)
    }

    @Test fun explicitlyOpenedReadMemberStartsExpanded() = runTest(dispatcher) {
        val core = FakeCore().apply {
            mail = listOf(row(1), row(2), row(3, unread = true), row(4))
            conversationIds = listOf(1, 2, 3, 4)
        }
        val model = model(core); model.start(); model.select(1)
        assertEquals(1L, model.message?.row?.id)
        assertEquals(setOf(1L, 3L, 4L), model.expandedIds)
        assertEquals(listOf(3L to true), core.readCalls)
    }

    @Test fun notificationContentGroupsAccountsAndTargetsNewestMail() {
        val first = row(1, "a").copy(senderName = "", senderAddress = "sender@example.test", subject = "First", dateUnix = 1)
        assertTrue(mailNotices(emptyList()).isEmpty())
        assertEquals(listOf(MailNotice(MailTarget("a", 1), "sender@example.test", "First")), mailNotices(listOf(first)))
        val named = first.copy(account = "b", senderName = "Sender")
        assertEquals("Sender", mailNotices(listOf(named)).single().title)
        val second = first.copy(id = 2, dateUnix = 2, subject = "Second")
        val third = second.copy(id = 3, subject = "Third")
        val fourth = third.copy(id = 4, subject = "Fourth")
        val notices = mailNotices(listOf(first, named, second, fourth, third))
        assertEquals(2, notices.size)
        assertEquals(MailNotice(MailTarget("a", 4), "4 new messages", "Fourth\nThird\nSecond"), notices[0])
    }

    @Test fun notificationSelectsAccountAndMessageOutsideCurrentSearchAndMailbox() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(42, "second")) }
        val model = model(core)
        model.start()
        model.changeScope("fixture", Mailbox.SENT)
        model.changeSearch("old search")
        model.openNotification(MailTarget("second", 42))
        assertEquals("second", model.accountId)
        assertEquals(Mailbox.INBOX, model.mailbox)
        assertEquals("", model.searchText)
        assertEquals(42L, model.selectedId)
        assertEquals(42L, model.message?.row?.id)
    }

    @Test fun recipientTokensUseDesktopBoundariesAndPreserveEarlierAddresses() {
        assertEquals("", recipientToken(""))
        assertEquals("", recipientToken("  "))
        assertEquals("An", recipientToken("An"))
        assertEquals("An", recipientToken("one@example.com,  An "))
        assertEquals("An", recipientToken("one@example.com;\r\nAn"))
        assertEquals("", recipientToken("one@example.com, "))
        assertEquals("An", recipientToken("\"Team, West\" <west@example.com>, An"))
        assertEquals("\"Team, West", recipientToken("\"Team, West"))
        assertEquals("An", recipientToken("\"Team\\\", West\" <west@example.com>; An"))
        assertEquals("An", recipientToken("One (team, (west; east)) <one@example.com>, An"))
        assertEquals("odd <one,two", recipientToken("odd <one,two"))
        assertEquals("Éq", recipientToken("Åsa@example.com, Éq"))
        assertEquals("\"Team, West\" <west@example.com>, ", recipientToken("An", "\"Team, West\" <west@example.com>"))
        assertEquals("one@example.com,  \"Team, West\" <west@example.com>, ", recipientToken("one@example.com,  An", "\"Team, West\" <west@example.com>"))
        assertEquals("\"Team, West\" <west@example.com>, \"Team, West\" <west@example.com>, ", recipientToken("\"Team, West\" <west@example.com>, We", "\"Team, West\" <west@example.com>"))
        assertEquals("one@example.com;\r\n\"Team, West\" <west@example.com>, ", recipientToken("one@example.com;\r\nWe", "\"Team, West\" <west@example.com>"))
        assertEquals("\"Team, West\" <west@example.com>, ", recipientToken("\"Team, W", "\"Team, West\" <west@example.com>"))
    }

    @Test fun safeAttachmentNames() {
        for ((input, expected) in listOf("../../secret.txt" to "secret.txt", "..\\..\\safe.pdf" to "safe.pdf",
            "" to "attachment", " . " to "attachment", ".." to "attachment", "dir/" to "attachment",
            " \u0000\n\t " to "attachment", " a\u0000b\u007fc.txt " to "abc.txt")) {
            assertEquals(expected, safeAttachmentName(input))
        }
        assertEquals(120, safeAttachmentName("x".repeat(121)).length)
    }
    @Test fun pickedAttachmentsWarnRemoveAutosaveAndRestore() = runTest(dispatcher) {
        val file = pickedAttachment("../ report.pdf", "application/pdf", byteArrayOf(1, 2))
        assertEquals("report.pdf", file.filename)
        assertEquals("application/octet-stream", pickedAttachment(null, null, byteArrayOf()).mimeType)
        assertEquals("attachment", pickedAttachment(null, null, byteArrayOf()).filename)
        val core = FakeCore(); val model = model(core); model.start()
        model.draft = ComposeDraft("fixture")
        model.attach { listOf(file, SendAttachment("big.bin", "application/octet-stream", ByteArray(ATTACHMENT_WARNING_BYTES))) }
        assertFalse(model.attaching)
        assertTrue(model.draft!!.attachmentsTooLarge)
        model.removeAttachment(1)
        assertFalse(model.draft!!.attachmentsTooLarge)
        advanceTimeBy(500); runCurrent()
        assertEquals(listOf(file), core.saved.values.single().attachments)
        model.closeCompose(discard = false)
        model.attach { error("a closed composer must not read") }
        assertNull(model.draft)
        model.showDrafts(); model.openDraft(model.drafts.single())
        assertEquals(listOf(file), model.draft?.attachments)
    }
    @Test fun attachmentClearsOldCacheWritesBytesAndBlocksDoubleTaps() = runTest(dispatcher) {
        val directory = temporary.newFolder("attachments")
        val old = File(directory, "old.txt").apply { writeText("old") }
        val core = FakeCore()
        val model = MailModel(open = { core }, attachmentDirectory = directory)
        model.start()
        assertFalse(old.exists())
        val part = MailAttachment("2", "../../fixture.bin", "application/octet-stream", 2u)
        val gate = CompletableDeferred<Unit>(); core.attachmentGate = gate
        val pending = async { model.openAttachment(42, part) }; runCurrent()
        assertEquals(setOf(42L to "2"), model.downloadingAttachments)
        assertNull(model.openAttachment(42, part))
        assertEquals(listOf(42L to "2"), core.attachmentCalls)
        gate.complete(Unit)
        val file = pending.await()!!
        assertArrayEquals(byteArrayOf(0, -1), file.readBytes())
        assertEquals("fixture.bin", file.name)
        assertNotNull(UUID.fromString(file.parentFile!!.name))
        assertEquals(directory, file.parentFile!!.parentFile)
        assertTrue(model.downloadingAttachments.isEmpty())
        assertNotEquals(file, model.openAttachment(42, part))
        core.rejectAttachment = true
        model.perform { model.openAttachment(42, part) }.join()
        assertEquals("download failed", model.error)
        assertTrue(model.downloadingAttachments.isEmpty())
    }
    @Test fun attachmentCannotOpenAfterChangingMessage() = runTest(dispatcher) {
        val core = FakeCore(); val model = model(core); model.start()
        val gate = CompletableDeferred<Unit>(); core.attachmentGate = gate
        val pending = async { model.openAttachment(42, MailAttachment("2", "file.txt", "text/plain", 2u)) }; runCurrent()
        model.clearSelection()
        gate.complete(Unit)
        assertNull(pending.await())
        assertTrue(model.downloadingAttachments.isEmpty())
    }
    @Test fun messageIdUsesLastDomainAndCompactLowercaseUuid() {
        for ((email, domain) in listOf("name@earlier@example.test" to "example.test", "missing" to "localhost")) {
            val id = draftMessageId(email)
            assertTrue(id.matches(Regex("<[0-9a-f]{32}@${Regex.escape(domain)}>")))
            assertNotEquals(id, draftMessageId(email))
        }
    }
    @Test fun inboxReloadSurvivesDraftListFailure() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1)); rejectDraftList = true }
        val model = model(core); model.start()
        assertEquals(listOf(1L), model.rows.map { it.id })
        assertNotNull(model.error)
    }
    @Test fun discardDuringDraftListLoadDropsStaleRows() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1)) }
        val model = model(core); model.start()
        model.draft = ComposeDraft("fixture", body = "saved")
        model.closeCompose(discard = false)
        model.openDraft(model.drafts.single())
        val gate = CompletableDeferred<Unit>(); core.draftListGate = gate
        val load = async { model.reload() }; runCurrent()
        assertFalse(load.isCompleted)
        model.closeCompose(discard = true)
        gate.complete(Unit); load.await()
        assertTrue(model.drafts.isEmpty())
        assertTrue(model.savedDraftIds.isEmpty())
        assertEquals(listOf(1L), model.rows.map { it.id })
    }
    @Test fun openingDeletedDraftRemovesListRow() = runTest(dispatcher) {
        val core = FakeCore(); val model = model(core); model.start()
        model.draft = ComposeDraft("fixture", body = "saved")
        model.closeCompose(discard = false)
        val row = model.drafts.single()
        core.saved.clear()
        model.openDraft(row)
        assertTrue(model.drafts.isEmpty())
        assertNull(model.draft)
        assertNull(model.error)
    }

    @Test fun editsDebounceAndKeepFlushesBeforeClosingAndRestores() = runTest(dispatcher) {
        val core = FakeCore()
        val model = model(core); model.start()
        model.draft = ComposeDraft("fixture", body = "first")
        advanceTimeBy(400)
        model.draft = model.draft!!.copy(body = "latest")
        advanceTimeBy(499); runCurrent()
        assertEquals(0, core.saveCalls)
        advanceTimeBy(1); runCurrent()
        assertEquals("latest", core.saved.values.single().body)
        model.draft = model.draft!!.copy(subject = "Last edit")
        model.closeCompose(discard = false)
        assertNull(model.draft)
        assertEquals("Last edit", core.saved.values.single().subject)
        val reopened = model(core); reopened.start(); reopened.showDrafts()
        reopened.openDraft(reopened.drafts.single())
        assertEquals("latest", reopened.draft?.body)
        assertEquals("Last edit", reopened.draft?.subject)
    }
    @Test fun discardWaitsForInflightAutosaveAndCannotResurrectDraft() = runTest(dispatcher) {
        val core = FakeCore()
        val model = model(core); model.start()
        model.draft = ComposeDraft("fixture", body = "saved")
        val gate = CompletableDeferred<Unit>(); core.saveGate = gate
        advanceTimeBy(500); runCurrent()
        assertEquals(1, core.saveCalls)
        val close = async { model.closeCompose(discard = true) }; runCurrent()
        assertFalse(close.isCompleted)
        gate.complete(Unit); close.await(); advanceUntilIdle()
        assertNull(model.draft)
        assertTrue(core.saved.isEmpty())
    }
    @Test fun saveAndDiscardFailuresKeepComposerAndEdits() = runTest(dispatcher) {
        val core = FakeCore()
        val model = model(core); model.start()
        model.draft = ComposeDraft("fixture", body = "keep me")
        core.rejectSave = true
        try { model.closeCompose(discard = false); fail("save should fail") } catch (_: IllegalStateException) { }
        assertEquals("keep me", model.draft?.body)
        core.rejectSave = false; core.rejectDelete = true
        try { model.closeCompose(discard = true); fail("discard should fail") } catch (_: IllegalStateException) { }
        assertEquals("keep me", model.draft?.body)
        assertFalse(model.sending)
    }
    @Test fun replyRestoresOnlyMatchingAccountAndSendConsumesSavedDraft() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(42, account = "source")) }
        val model = model(core); model.start()
        core.saved["other"] = LocalDraft("other", "another", "other@example.test", "", "wrong", "wrong", "<42>", emptyList(), emptyList())
        model.reply(42)
        assertFalse(model.draft!!.restored)
        model.draft = model.draft!!.copy(body = "answer")
        model.closeCompose(discard = false)
        model.reply(42)
        assertTrue(model.draft!!.restored)
        assertEquals("answer", model.draft?.body)
        model.send()
        assertNull(model.draft)
        assertEquals("answer", core.sent.single().body)
        assertEquals(42L, core.sent.single().replyTo)
        assertEquals(setOf("other"), core.saved.keys)
    }
    @Test fun htmlQuoteSurvivesSaveAndRestore() = runTest(dispatcher) {
        val quote = QuotedMail("> Ready", "<blockquote type=\"cite\"><p>Ready</p></blockquote>")
        val core = FakeCore().apply { mail = listOf(row(42)); preparedQuote = quote }
        val model = model(core); model.start()
        model.reply(42)
        assertEquals(quote, model.draft?.quoted)
        model.closeCompose(discard = false)
        assertEquals(quote, core.saved.values.single().quoted)
        model.reply(42)
        assertTrue(model.draft!!.restored)
        assertEquals(quote, model.draft?.quoted)
    }
    @Test fun openingStaleDraftRowReadsLatestSavedBody() = runTest(dispatcher) {
        val core = FakeCore(); val model = model(core); model.start()
        model.draft = ComposeDraft("fixture", body = "before")
        model.closeCompose(discard = false)
        val stale = model.drafts.single()
        core.saved[stale.id] = core.saved.getValue(stale.id).copy(body = "latest on disk")
        model.openDraft(stale)
        assertEquals("latest on disk", model.draft?.body)
        model.closeCompose(discard = true)
    }

    @Test fun changingSenderMovesEditsToNewIdentityAndClearedFieldsAutosave() = runTest(dispatcher) {
        val core = FakeCore(); val model = model(core); model.start()
        model.draft = ComposeDraft("fixture", body = "keep edits")
        advanceTimeBy(500); runCurrent()
        val old = model.draft!!.id
        model.changeComposeAccount("second")
        assertEquals("second", model.draft?.account)
        assertNotEquals(old, model.draft?.id)
        assertEquals("keep edits", core.saved.values.single().body)
        assertEquals("second", core.saved.values.single().account)
        model.draft = model.draft!!.copy(body = "")
        advanceTimeBy(500); runCurrent()
        assertEquals("", core.saved.values.single().body)
        model.closeCompose(discard = true)
    }

    @Test fun backgroundAndDismissalFlushTheLastEdit() = runTest(dispatcher) {
        val core = FakeCore(); val model = model(core); model.start()
        model.draft = ComposeDraft("fixture", body = "background")
        model.setForeground(false)
        assertEquals("background", core.saved.values.single().body)
        model.draft = model.draft!!.copy(body = "dismissed")
        model.draft = null
        runCurrent()
        assertEquals("dismissed", core.saved.values.single().body)
    }

    @Test fun refreshRetainsLoadedPagesAndScopeChangeResetsThem() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = (1L..250L).reversed().map { row(it) } }
        val model = model(core)
        model.start()
        assertEquals(100, model.rows.size)
        model.reload(more = true)
        assertEquals(200, model.rows.size)
        model.sync()
        assertEquals(200, model.rows.size)
        model.reload(more = true)
        assertEquals(250, model.rows.size)
        assertFalse(model.hasMore)
        model.changeScope("other", Mailbox.SENT)
        assertTrue(model.rows.isEmpty())
        assertEquals("other", model.accountId)
        assertEquals(Mailbox.SENT, model.mailbox)
    }
    @Test fun notificationDoesNotOverrideNavigationDuringItsReload() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(42, "second")) }
        val model = model(core); model.start()
        val gate = CompletableDeferred<Unit>(); core.pageGate = gate
        val open = async { model.openNotification(MailTarget("second", 42)) }; runCurrent()
        core.pageGate = null
        model.changeScope("second", Mailbox.SENT)
        model.changeScope("second", Mailbox.INBOX)
        gate.complete(Unit); open.await()
        assertNull(model.selectedId)
    }
    @Test fun staleReloadCannotReplaceNewScope() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1)) }
        val model = model(core); model.start()
        val gate = CompletableDeferred<Unit>()
        core.pageGate = gate
        val old = async { model.reload() }; runCurrent()
        core.pageGate = null
        model.changeScope("other", Mailbox.INBOX)
        gate.complete(Unit); old.await()
        assertTrue(model.rows.isEmpty())
    }
    @Test fun searchPagesCachedMailAcrossAccountsAndResetsOnQueryAndScopeChanges() = runTest(dispatcher) {
        val core = FakeCore().apply {
            mail = (1L..250L).map { row(it, account = if (it % 2L == 0L) "second" else "fixture").copy(subject = "Meeting") } +
                row(251).copy(subject = "Receipt")
        }
        val model = model(core); model.start(); model.select(1)
        model.changeSearch("  Meeting \n")
        assertNull(model.selectedId)
        assertEquals(100, model.rows.size)
        assertEquals(Triple(null, "Meeting", 0u), core.searchCalls.last())
        model.reload(more = true)
        assertEquals(200, model.rows.size)
        model.sync()
        assertEquals(200, model.rows.size)
        model.reload(more = true)
        assertEquals(250, model.rows.size)
        assertFalse(model.hasMore)
        model.changeScope("second", Mailbox.SENT)
        assertEquals(100, model.rows.size)
        assertEquals(Triple("second", "Meeting", 0u), core.searchCalls.last())
        assertTrue(model.rows.all { it.account == "second" })
        model.reload(more = true)
        assertEquals(125, model.rows.size)
        model.changeSearch("Receipt")
        assertTrue(model.rows.isEmpty())
        model.changeScope(null, Mailbox.INBOX)
        assertEquals(listOf(251L), model.rows.map { it.id })
        val searches = core.searchCalls.size
        model.changeSearch(" \n")
        assertEquals(100, model.rows.size)
        assertEquals(searches, core.searchCalls.size)
        assertTrue(model.hasMore)
    }
    @Test fun staleSearchCannotReplaceAnotherQueryOrAccountOrClearedSearch() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1).copy(subject = "Old"), row(2).copy(subject = "New")) }
        val model = model(core); model.start()
        for (change in listOf<suspend () -> Unit>(
            { model.changeSearch("New") },
            { model.changeScope("other", Mailbox.INBOX) },
            { model.changeSearch("") },
        )) {
            model.changeScope(null, Mailbox.INBOX); model.changeSearch("")
            val gate = CompletableDeferred<Unit>(); core.searchGate = gate
            val old = async { model.changeSearch("Old") }; runCurrent()
            core.searchGate = null
            change()
            val expected = model.rows
            gate.complete(Unit); old.await()
            assertEquals(expected, model.rows)
        }
    }
    @Test fun unreadFilterKeepsUnfilteredPagingOffsetsAndLoadMoreAvailable() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = (1L..150L).map { row(it, unread = it > 100).copy(subject = "Match") } }
        val model = model(core); model.start()
        model.unreadOnly = true
        assertTrue(model.visibleRows.isEmpty())
        assertTrue(model.hasMore)
        model.reload(more = true)
        assertEquals((101L..150L).toList(), model.visibleRows.map { it.id })
        assertFalse(model.hasMore)
        model.unreadOnly = false
        assertEquals(core.mail, model.visibleRows)
    }
    @Test fun searchShowsReadMatchesUnderTheUnreadFilterAndRestoresItAfter() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1, unread = false).copy(subject = "Invoice"), row(2, unread = true)) }
        val model = model(core); model.start(); model.unreadOnly = true
        assertEquals(listOf(2L), model.visibleRows.map { it.id })
        model.changeSearch("Invoice")
        assertEquals(listOf(1L), model.visibleRows.map { it.id })
        model.changeSearch(" ")
        assertEquals(listOf(2L), model.visibleRows.map { it.id })
        model.changeSearch("")
        assertEquals(listOf(2L), model.visibleRows.map { it.id })
    }
    @Test fun staleSearchErrorsAreIgnoredButCurrentErrorsAreReported() = runTest(dispatcher) {
        val core = FakeCore()
        val model = model(core); model.start()
        core.rejectSearch = true
        val gate = CompletableDeferred<Unit>(); core.searchGate = gate
        val old = model.perform { model.changeSearch("Old") }; runCurrent()
        model.changeSearch("")
        gate.complete(Unit); old.join()
        assertNull(model.error)
        model.perform { model.changeSearch("New") }.join()
        assertEquals("Fixture search refused", model.error)
    }
    @Test fun paginationDuringActionRefreshKeepsRemovedMailOutAndDoesNotSkipRows() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = (1L..250L).reversed().map { row(it) } }
        val model = model(core); model.start()
        val gate = CompletableDeferred<Unit>(); core.pageGate = gate
        val action = async { model.act(MailAction.Done, 250) }; runCurrent()
        core.pageGate = null
        model.reload(more = true)
        gate.complete(Unit); action.await()
        assertEquals(core.mail.take(200), model.rows)
        model.reload(more = true)
        assertEquals(core.mail, model.rows)
        assertFalse(model.hasMore)
    }
    @Test fun actionStaysBusyUntilTheListShowsIt() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1), row(2)) }
        val model = model(core); model.start()
        val gate = CompletableDeferred<Unit>(); core.pageGate = gate
        val action = async { model.act(MailAction.Done, 1) }; runCurrent()
        assertTrue(model.working)
        assertEquals(listOf(1L, 2L), model.rows.map { it.id })
        gate.complete(Unit); action.await()
        assertFalse(model.working)
        assertEquals(listOf(2L), model.rows.map { it.id })
    }
    @Test fun messageReadsIncludingAfterMarkReadRunOffMain() = runTest(dispatcher) {
        val main = Thread.currentThread()
        val core = FakeCore().apply { mail = listOf(row(1, unread = true)) }
        val model = model(core); model.start()
        val gate = CompletableDeferred<Unit>(); core.messageGate = gate
        val started = CompletableDeferred<Unit>(); core.messageStarted = started
        val selection = model.perform { model.select(1) }
        started.await()
        gate.complete(Unit); selection.join()
        assertNull(model.error)
        assertEquals(4, core.messageThreads.size)
        assertTrue(core.messageThreads.all { it !== main })
        assertSame(main, core.markReadThread)
        assertFalse(model.message!!.row.unread)
    }
    @Test fun explicitReadStateUsesConfirmedFlagsAndRetainsMessageOnFailure() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1)) }
        val model = model(core); model.start(); model.select(1); model.unreadOnly = true
        model.setRead(1, false)
        assertTrue(model.message!!.row.unread)
        assertEquals(listOf(1L), model.visibleRows.map { it.id })
        core.rejectRead = true
        model.perform { model.setRead(1, true) }.join()
        assertEquals("Fixture read refused", model.error)
        assertTrue(model.message!!.row.unread)
        assertTrue(model.rows.single().unread)
        assertFalse(model.working)
        core.rejectRead = false
        model.setRead(1, true)
        assertFalse(model.message!!.row.unread)
        assertTrue(model.visibleRows.isEmpty())
        assertEquals("body", model.message!!.textBody)
        assertEquals(listOf(1L to false, 1L to true, 1L to true), core.readCalls)
    }
    @Test fun pendingReadDoesNotOverwriteNewSelectionOrAcceptDuplicateAction() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1), row(2, unread = true)) }
        val model = model(core); model.start(); model.select(1)
        val gate = CompletableDeferred<Unit>(); core.readGate = gate
        val read = async { model.setRead(1, false) }; runCurrent()
        assertTrue(model.working)
        model.setRead(1, false)
        model.act(MailAction.Delete, 1)
        assertEquals(listOf(1L to false), core.readCalls)
        assertTrue(core.deleted.isEmpty())
        core.readGate = null
        model.select(2)
        assertFalse(model.message!!.row.unread)
        gate.complete(Unit); read.await()
        assertEquals(2L, model.message!!.row.id)
        assertFalse(model.message!!.row.unread)
        assertTrue(model.rows.first { it.id == 1L }.unread)
        assertFalse(model.working)
    }
    @Test fun pendingDeleteAllowsAnotherMessageToBeMarkedReadAndRetainsSelectionOnFailure() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1), row(2, unread = true)) }
        val model = model(core); model.start(); model.select(1)
        core.rejectAction = true
        model.perform { model.act(MailAction.Delete, 1) }.join()
        assertEquals(1L, model.selectedId)
        assertEquals(2, model.rows.size)
        core.rejectAction = false
        val gate = CompletableDeferred<Unit>(); core.actionGate = gate
        val action = async { model.act(MailAction.Delete, 1) }; runCurrent()
        model.setRead(1, false)
        assertTrue(core.readCalls.isEmpty())
        model.select(2)
        assertFalse(model.message!!.row.unread)
        gate.complete(Unit); action.await()
        assertEquals(2L, model.selectedId)
        assertEquals(listOf(2L), model.rows.map { it.id })
        assertEquals(listOf(1L), core.deleted)
        assertFalse(model.working)
    }
    @Test fun delayedReadRefreshCannotReplaceNewMessage() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1), row(2)) }
        val model = model(core); model.start(); model.select(1)
        val gate = CompletableDeferred<Unit>(); core.messageGate = gate
        val started = CompletableDeferred<Unit>(); core.messageStarted = started
        val read = async { model.setRead(1, false) }; started.await()
        core.messageGate = null
        model.select(2)
        gate.complete(Unit); read.await()
        assertEquals(2L, model.message!!.row.id)
        assertFalse(model.message!!.row.unread)
        assertTrue(model.rows.first { it.id == 1L }.unread)
    }
    @Test fun lateMessageCannotReplaceNewSelectionAndReadFailureKeepsCachedBody() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1), row(2, unread = true)) }
        val model = model(core); model.start()
        val gate = CompletableDeferred<Unit>()
        core.messageGate = gate
        val started = CompletableDeferred<Unit>(); core.messageStarted = started
        val first = async { model.select(1) }; started.await()
        core.messageGate = null
        core.rejectRead = true
        try { model.select(2); fail("expected refusal") } catch (_: IllegalStateException) { }
        gate.complete(Unit); first.await()
        assertEquals(2L, model.message?.row?.id)
        assertTrue(model.message!!.row.unread)
        assertEquals("body", model.message?.textBody)
    }
    @Test fun replyUsesCoreCompositionAndPreservesSourceAccountWhenSending() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(42, account = "second-account")) }
        val model = model(core); model.start()
        model.reply(42)
        val draft = model.draft!!
        assertEquals("second-account", draft.account)
        assertEquals("sender@example.test", draft.to)
        assertEquals("", draft.cc)
        assertEquals("Re: Subject", draft.subject)
        assertEquals("\n\n-- \nSignature\n\n> body", draft.body)
        assertEquals(42L, draft.replyTo)
        model.send()
        assertEquals(draft.account, core.sent.single().account)
        assertEquals(draft.body, core.sent.single().body)
        assertEquals(draft.replyTo, core.sent.single().replyTo)
    }
    @Test fun delayedReplyCannotOverwriteEditedCompose() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1)) }
        val model = model(core); model.start(); model.select(1)
        val gate = CompletableDeferred<Unit>(); core.replyGate = gate
        val reply = async { model.reply(1, ComposeKind.FORWARD) }; runCurrent()
        model.draft = ComposeDraft("fixture")
        model.draft = model.draft!!.copy(body = "Unsent text")
        val edited = model.draft
        gate.complete(Unit); reply.await()
        assertEquals(edited, model.draft)
    }
    @Test fun replyAllAndForwardKeepPreparedFieldsAndAttachmentsThroughEditsAndRetry() = runTest(dispatcher) {
        val core = FakeCore().apply {
            mail = listOf(row(42, account = "second-account"))
            preparedAttachments = listOf(SendAttachment("report.txt", "text/plain", byteArrayOf(1, 2, 3)))
        }
        val model = model(core); model.start()
        for (kind in listOf(ComposeKind.REPLY_ALL, ComposeKind.FORWARD)) {
            model.reply(42, kind)
            val prepared = model.draft!!
            assertEquals(kind, core.composeKinds.last())
            assertEquals("second-account", prepared.account)
            assertEquals(if (kind == ComposeKind.FORWARD) "Forward" else "Reply all", prepared.title)
            assertEquals(if (kind == ComposeKind.FORWARD) null else 42L, prepared.replyTo)
            assertEquals(if (kind == ComposeKind.FORWARD) "" else "copy@example.test", prepared.cc)
            assertEquals(core.preparedAttachments, prepared.attachments)
            model.draft = prepared.copy(to = "recipient@example.test", body = "Edited quote")
            val edited = model.draft!!
            core.rejectSend = true
            try { model.send(); fail("expected refusal") } catch (_: IllegalStateException) { }
            assertEquals(edited, model.draft)
            core.rejectSend = false
            model.send()
            assertNull(model.draft)
            val sent = core.sent.last()
            assertEquals(edited.copy(id = sent.id, title = sent.title), sent)
            assertArrayEquals(byteArrayOf(1, 2, 3), sent.attachments.single().data)
        }
    }
    @Test fun failedForwardPreparationDoesNotOpenAnIncompleteDraft() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1)); rejectCompose = true }
        val model = model(core); model.start()
        model.perform { model.reply(1, ComposeKind.FORWARD) }.join()
        assertNull(model.draft)
        assertEquals("Fixture attachment fetch refused", model.error)
        assertTrue(core.sent.isEmpty())
    }
    @Test fun delayedReplyStaysDismissedAfterComposeClosesOrSelectionChanges() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1), row(2)) }
        val model = model(core); model.start()
        for (navigate in listOf<suspend () -> Unit>(
            { model.draft = ComposeDraft("fixture"); model.draft = null },
            { model.clearSelection() },
            { model.select(2) },
            { model.changeScope(null, Mailbox.SENT) },
        )) {
            model.select(1)
            val gate = CompletableDeferred<Unit>(); core.replyGate = gate
            val reply = async { model.reply(1) }; runCurrent()
            navigate()
            gate.complete(Unit); reply.await()
            assertNull(model.draft)
        }
    }
    @Test fun newestReplyWinsEvenIfOlderRequestFinishesLast() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1), row(2)) }
        val model = model(core); model.start()
        val gate = CompletableDeferred<Unit>(); core.replyGate = gate
        val first = async { model.reply(1) }; runCurrent()
        core.replyGate = null
        model.reply(2)
        gate.complete(Unit); first.await()
        assertEquals(2L, model.draft?.replyTo)
    }
    @Test fun sendDismissesOnlyAfterDurableEnqueueAndDoesNotRequeueOnSyncFailure() = runTest(dispatcher) {
        val core = FakeCore()
        val model = model(core); model.setForeground(true)
        val draft = ComposeDraft("fixture", "to@example.test", "cc@example.test", "Subject", "**body**", 42)
        model.draft = draft
        core.rejectSend = true
        try { model.send(); fail("expected refusal") } catch (_: IllegalStateException) { }
        assertEquals(draft, model.draft)
        assertFalse(model.sending)
        core.rejectSend = false; core.rejectSync = true
        model.send()
        assertNull(model.draft)
        assertEquals(1, core.sent.size)
        assertEquals(draft.account, core.sent.single().account)
        assertEquals(draft.body, core.sent.single().body)
        assertEquals(draft.replyTo, core.sent.single().replyTo)
        runCurrent(); advanceTimeBy(5000); runCurrent()
        assertNotNull(model.error)
        model.sync()
        assertEquals(1, core.sent.size)
    }
    @Test fun inboxAppearsBeforeTheRestOfSyncFinishes() = runTest(dispatcher) {
        val core = FakeCore()
        val model = model(core); model.start()
        val gate = CompletableDeferred<Unit>(); core.syncGate = gate
        core.mail = listOf(row(1))
        val sync = async { model.sync() }
        try {
            runCurrent()
            assertTrue(model.syncing)
            assertEquals(listOf(1L), model.rows.map { it.id })
            assertFalse(model.working)
            assertTrue(model.folderActionsBusy)
            model.act(MailAction.Done, 1)
            assertTrue(core.doneCalls.isEmpty())
            model.reply(1)
            assertEquals(1L, model.draft?.replyTo)
            model.inboxSynced(true); runCurrent()
            assertFalse(model.folderActionsBusy)
            assertFalse(model.working)
            assertTrue(model.syncing)
        } finally { gate.complete(Unit); sync.await() }
    }

    @Test fun cachedReadsAndSendRemainAvailableDuringSync() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1)) }
        val model = model(core); model.start()
        val gate = CompletableDeferred<Unit>(); core.syncGate = gate
        val sync = async { model.sync() }; runCurrent()
        model.select(1)
        model.draft = ComposeDraft("fixture", "to@example.test")
        model.send()
        assertNull(model.draft)
        assertEquals(1L, model.message?.row?.id)
        assertEquals(1, core.sent.size)
        core.syncGate = null; gate.complete(Unit); sync.await()
        assertFalse(model.syncing)
    }
    @Test fun laterWakesInForegroundAndStopsInBackground() = runTest(dispatcher) {
        val core = FakeCore().apply { due = 10 }
        val model = model(core) { testScheduler.currentTime }
        model.setForeground(true)
        val initial = core.pageCalls
        core.due = null
        advanceTimeBy(10_001); runCurrent()
        assertTrue(core.pageCalls > initial)
        core.due = 20
        model.reload()
        model.setForeground(false)
        val stopped = core.pageCalls
        advanceTimeBy(20_000); runCurrent()
        assertEquals(stopped, core.pageCalls)
    }
    @Test fun actionsKeepSelectionOnFailureAndUseCoreSnoozeDeadline() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1)) }
        val model = model(core); model.start(); model.select(1)
        core.rejectAction = true
        try { model.act(MailAction.Done, 1); fail("expected refusal") } catch (_: IllegalStateException) { }
        assertEquals(1L, model.selectedId)
        assertFalse(model.working)
        core.rejectAction = false
        model.act(MailAction.Later, 1)
        assertEquals(listOf(1L) to 86_400L, core.snoozed)
        assertNull(model.selectedId)
    }

    @Test fun foldersOpenTheirMailMoveWithUndoAndCloseWhenGone() = runTest(dispatcher) {
        val receipts = MailFolder(10, "fixture", "Receipts", "Receipts", 0u, 1u)
        val elsewhere = MailFolder(11, "other", "Elsewhere", "Elsewhere", 0u, 0u)
        val core = FakeCore().apply { mail = listOf(row(1), row(2)); folderList = listOf(receipts, elsewhere); folderRows = mapOf(10L to listOf(row(7))) }
        val model = model(core); model.start()
        assertEquals(listOf(receipts, elsewhere), model.folders)
        assertEquals("a message moves only within its account", listOf(receipts), model.moveTargets("fixture"))
        model.move(2, receipts)
        assertEquals("Moved to Receipts", model.notice)
        assertEquals(listOf(listOf(2L) to 10L), core.moved)
        assertEquals(10L, model.undoChanges.single().toFolder)
        assertEquals(listOf(1L), model.rows.map { it.id })
        model.undoAction()
        assertEquals(listOf(1L, 2L), model.rows.map { it.id })
        model.openFolder(receipts)
        assertEquals(receipts, model.folder); assertEquals("fixture", model.accountId)
        assertEquals(listOf(7L), model.rows.map { it.id })
        assertTrue("the open folder is no target", model.moveTargets("fixture").isEmpty())
        model.changeSearch("Mail")
        assertEquals("search covers the account, so the open folder is a target", listOf(receipts), model.moveTargets("fixture"))
        model.changeSearch("")
        model.changeScope("fixture", Mailbox.INBOX)
        assertNull(model.folder); assertEquals(listOf(1L, 2L), model.rows.map { it.id })
        // A folder the server dropped closes back to the mailbox under it.
        model.openFolder(receipts)
        core.folderList = listOf(elsewhere)
        model.reload()
        assertNull(model.folder); assertEquals(listOf(1L, 2L), model.rows.map { it.id })
    }

    @Test fun listReadActionMarksEveryVisibleMember() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(3, unread = true).copy(messageCount = 2u, messageIds = listOf(3, 1))) }
        val model = model(core); model.start()
        model.setRead(model.rows.single())
        assertEquals(listOf(3L to true, 1L to true), core.readCalls)
        model.setRead(model.rows.single())
        assertEquals("a read row marks unread", 3L to false, core.readCalls[2])
        // Busy until the list shows the flag, so no list action can replace the row between members.
        core.pageGate = CompletableDeferred()
        val reading = async { model.setRead(3, true) }
        runCurrent()
        assertTrue(model.working)
        core.pageGate!!.complete(Unit); reading.await()
        assertFalse(model.working)
    }

    @Test fun trashListsReadMailEvenWithTheUnreadFilterOn() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1), row(2, unread = true)) }
        val model = model(core); model.start()
        model.unreadOnly = true
        assertEquals(listOf(2L), model.visibleRows.map { it.id })
        model.changeScope(null, Mailbox.TRASH)
        assertEquals("Empty Trash deletes what Trash shows", listOf(1L, 2L), model.visibleRows.map { it.id })
    }

    @Test fun emptyTrashRunsOnlyInTrashAndDropsUndo() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1), row(2)) }
        val model = model(core); model.start()
        model.emptyTrash()
        assertTrue("never outside Trash", core.emptied.isEmpty())
        model.act(MailAction.Delete, 1)
        model.changeScope(null, Mailbox.TRASH)
        model.emptyTrash()
        assertEquals(listOf<String?>(null), core.emptied)
        assertTrue(model.undoChanges.isEmpty()); assertNull(model.notice); assertFalse(model.working)
        model.changeScope("fixture", Mailbox.TRASH)
        core.rejectAction = true
        try { model.emptyTrash(); fail("expected refusal") } catch (_: IllegalStateException) { }
        assertEquals(listOf(null, "fixture"), core.emptied); assertFalse(model.working)
    }

    @Test fun nicknameUpdatesOnlyTheChosenAccountAndClearsToItsAddress() = runTest(dispatcher) {
        val core = FakeCore()
        val other = MailAccount("other", "other@example.test", "Fixture", label = "other@example.test")
        core.otherAccounts = listOf(other)
        val model = model(core); model.start()
        model.setNickname(model.accounts.first(), " Work ")
        assertEquals("Work", model.accounts.first().label)
        assertEquals("Fixture", model.accounts.first().displayName)
        assertEquals(other, model.accounts.last())
        model.setNickname(model.accounts.first(), "  ")
        assertNull(model.accounts.first().nickname)
        assertEquals("fixture@example.test", model.accounts.first().label)
    }

    @Test fun reloadKeepsAccountEditsMadeWhileReadingMail() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1), row(2), row(3)) }
        val model = model(core); model.start()
        for (edit in listOf<suspend () -> Unit>(
            { model.setName(model.accounts.single(), "Ada") },
            { model.setNickname(model.accounts.single(), "Work") },
        )) {
            core.mail = core.mail.drop(1)
            val gate = CompletableDeferred<Unit>(); core.pageGate = gate
            val load = async { model.reload() }; runCurrent()
            edit()
            gate.complete(Unit); load.await()
            assertEquals(core.accounts(), model.accounts)
            assertEquals(core.mail, model.rows)
        }
    }

    @Test fun accountNameSavesAndUpdatesTheAccount() = runTest(dispatcher) {
        val core = FakeCore(); val model = model(core); model.start()
        model.setName(model.accounts.single(), "  Ada ")
        assertEquals("Ada", model.accounts.single().displayName)
        model.setName(model.accounts.single(), "")
        assertEquals("an empty name falls back to the address", "fixture@example.test", model.accounts.single().displayName)
    }

    @Test fun newFolderListsAtOnceMovesTheMessageAndStaysOpenOnRefusal() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1), row(2)) }
        val model = model(core); model.start()
        val request = NewFolder("fixture", move = 2)
        model.newFolder = request
        model.createFolder(request, "Taxes")
        val taxes = model.folders.single()
        assertEquals("Taxes", taxes.name); assertEquals(listOf("fixture" to "Taxes"), core.created)
        assertNull("the dialog closes", model.newFolder)
        assertEquals("Move to's message moves into the new folder", listOf(listOf(2L) to taxes.id), core.moved)
        assertEquals("Moved to Taxes", model.notice)
        // A refusal throws core's words, so the dialog stays with the name and nothing lists.
        val again = NewFolder("fixture")
        model.newFolder = again
        core.rejectAction = true
        try { model.createFolder(again, "taxes"); fail("expected refusal") } catch (_: IllegalStateException) { }
        assertEquals(again, model.newFolder); assertEquals(listOf(taxes), model.folders)
    }

    @Test fun choosingTogglesRowsAndEndsWithTheLastOneOrANewScope() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1), row(2, unread = true), row(3)) }
        val model = model(core); model.start()
        assertFalse(model.choosing)
        model.choose(1); model.choose(3)
        assertTrue(model.choosing); assertEquals(listOf(1L, 3L), model.chosenRows.map { it.id })
        model.choose(1); model.choose(3)
        assertFalse("the last row off ends the selection", model.choosing)
        model.choose(2); model.endChoosing()
        assertFalse(model.choosing)
        model.choose(2); model.unreadOnly = true
        assertFalse("the filter ends the selection", model.choosing)
        model.choose(2)
        core.mail =core.mail.map { it.copy(unread = false) }
        model.reload()
        assertFalse("a row the filter hides after a sync leaves the selection", model.choosing)
        model.unreadOnly = false
        model.choose(2); model.changeSearch("Mail")
        assertFalse("a search ends the selection", model.choosing)
        model.changeSearch("")
        model.choose(2); model.changeScope(null, Mailbox.LATER)
        assertFalse("a scope change ends the selection", model.choosing)
    }

    @Test fun choiceSurvivesAReloadAndANewestMessageButNotARowThatLeft() {
        val old = listOf(row(1), row(2), row(3))
        val new = listOf(row(4).copy(messageIds = listOf(4, 1)), row(3))
        assertEquals(setOf(4L, 3L), keptChoice(old, new, setOf(1L, 2L, 3L)))
        assertTrue(keptChoice(old, new, setOf(2L)).isEmpty())
    }

    @Test fun batchDoneRunsPerAccountWithOneUndoAndEndsTheSelection() = runTest(dispatcher) {
        val thread = row(3).copy(messageCount = 2u, messageIds = listOf(3, 1))
        val core = FakeCore().apply { mail = listOf(row(2, account = "other"), thread, row(5)) }
        val model = model(core); model.start(); model.select(5)
        model.choose(2); model.choose(3); model.choose(5)
        model.actChosen(MailAction.Done)
        assertEquals("one call per row, every member of a conversation", listOf(listOf(2L), listOf(3L, 1L), listOf(5L)), core.doneCalls)
        assertFalse(model.choosing); assertNull("the open message left with them", model.selectedId)
        assertEquals("Moved to Done", model.notice)
        assertEquals(setOf(2L, 3L, 1L, 5L), model.undoChanges.map { it.id }.toSet())
        assertTrue(model.rows.isEmpty())
        model.undoAction()
        assertEquals(setOf(2L, 3L, 1L, 5L), core.undone.map { it.id }.toSet())
        assertFalse(model.working)
    }

    @Test fun oneAccountsRefusalKeepsUndoForTheOthers() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1), row(2, account = "other")); refusedIds = setOf(2) }
        val model = model(core); model.start(); model.select(2)
        model.choose(1); model.choose(2)
        try { model.actChosen(MailAction.Done); fail("expected refusal") } catch (_: IllegalStateException) { }
        assertEquals("the refused row's message stays open", 2L, model.selectedId)
        assertEquals(listOf(1L), model.undoChanges.map { it.id })
        assertEquals(listOf(2L), model.rows.map { it.id })
        assertFalse(model.working)
        // Every row refused: nothing moved, the list stays.
        model.choose(2)
        try { model.actChosen(MailAction.Done); fail("expected refusal") } catch (_: IllegalStateException) { }
        assertEquals(listOf(2L), model.rows.map { it.id })
    }

    @Test fun undoRunsPerAccountSoOneOutOfReachKeepsTheOthers() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1), row(2, account = "other")) }
        val model = model(core); model.start()
        model.choose(1); model.choose(2)
        model.actChosen(MailAction.Done)
        assertEquals(setOf("fixture", "other"), model.undoChanges.map { it.account }.toSet())
        core.unreachable = "fixture"
        try { model.undoAction(); fail("expected refusal") } catch (_: IllegalStateException) { }
        assertEquals(listOf(2L), core.undone.map { it.id })
        assertEquals(listOf(2L), model.rows.map { it.id })
        assertFalse(model.working)
    }

    @Test fun batchLaterDeleteAndMoveReuseTheSingleActions() = runTest(dispatcher) {
        val receipts = MailFolder(10, "fixture", "Receipts", "Receipts", 0u, 0u)
        val core = FakeCore().apply { mail = listOf(row(1), row(2), row(3), row(4, account = "other")); folderList = listOf(receipts) }
        val model = model(core); model.start()
        model.choose(1); model.choose(2)
        model.actChosen(MailAction.Later)
        assertEquals("one tap is tomorrow; the last of one call per row", listOf(2L) to 86_400L, core.snoozed)
        assertEquals(setOf(1L, 2L), model.undoChanges.map { it.id }.toSet())
        assertEquals("Moved to Later", model.notice)
        model.choose(1); model.actChosen(MailAction.Later, until = 18_000)
        assertEquals(listOf(1L) to 18_000L, core.snoozed)
        model.choose(1); model.choose(2); model.actChosen(MailAction.Delete)
        assertEquals(listOf(1L, 2L), core.deleted)
        model.choose(3); model.choose(4)
        model.moveChosen(receipts)
        assertTrue("a folder takes only its own account's mail", core.moved.isEmpty())
        assertTrue(model.choosing)
        model.choose(4)
        model.moveChosen(receipts)
        assertEquals(listOf(listOf(3L) to 10L), core.moved); assertEquals("Moved to Receipts", model.notice)
    }

    @Test fun batchReadMarksEveryMemberReadOrAllUnread() = runTest(dispatcher) {
        val thread = row(3).copy(messageCount = 2u, messageIds = listOf(3, 1))
        val core = FakeCore().apply { mail = listOf(row(2, unread = true), thread) }
        val model = model(core); model.start()
        model.choose(2); model.choose(3)
        model.setChosenRead()
        assertEquals("any unread row marks all read", listOf(2L to true, 3L to true, 1L to true), core.readCalls)
        assertFalse(model.choosing); assertFalse(model.working)
        core.readCalls.clear()
        model.choose(2); model.choose(3)
        model.setChosenRead()
        assertEquals("all read marks all unread", listOf(2L to false, 3L to false, 1L to false), core.readCalls)
    }

    @Test fun demoBatchLeavesInMemoryAndUndoBringsRowsBack() = runTest(dispatcher) {
        val core = FakeCore().apply { mail = listOf(row(1), row(2), row(3)) }
        val model = MailModel(open = { core }, attachmentDirectory = File(temporary.newFolder(), "attachments"), now = { 0 }, demo = true)
        model.start()
        model.choose(1); model.choose(3)
        model.actChosen(MailAction.Delete)
        assertEquals(listOf(2L), model.rows.map { it.id }); assertTrue(core.deleted.isEmpty())
        model.undoAction()
        assertEquals(listOf(1L, 2L, 3L), model.rows.map { it.id })
    }
}

internal class FakeCore : LagomCoreInterface {
    override suspend fun refreshContacts(accountId: String) = Unit
    override fun suggestContacts(accountId: String, query: String) = emptyList<ContactSuggestion>()
    var attachmentGate: CompletableDeferred<Unit>? = null
    var attachmentCalls = mutableListOf<Pair<Long, String>>()
    var rejectAttachment = false
    override suspend fun attachment(messageId: Long, section: String): ByteArray {
        attachmentCalls += messageId to section
        attachmentGate?.await()
        if (rejectAttachment) throw MailException.Failed("download failed")
        return byteArrayOf(0, -1)
    }
    override suspend fun inlineResource(id: Long, request: String): InlineResource = error("unused")
    /** Text and HTML per message; the default is HTML. `fetched` is what loadInline stores. */
    var bodies = mutableMapOf<Long, Pair<String, String?>>()
    var fetched = mutableMapOf<Long, Pair<String, String?>>()
    val inlineCalls = mutableListOf<Long>()
    var rejectInline = false
    var inlineGate: CompletableDeferred<Unit>? = null
    val readsBeforeInline = mutableListOf<Int>()
    override suspend fun loadInline(id: Long) {
        inlineCalls += id
        readsBeforeInline += readCalls.size
        inlineGate?.await()
        check(!rejectInline) { "Fixture fetch refused" }
        fetched.remove(id)?.let { bodies[id] = it }
    }
    val searchCalls = mutableListOf<Triple<String?, String, UInt>>()
    var searchGate: CompletableDeferred<Unit>? = null
    var rejectSearch = false
    override suspend fun search(accountId: String?, query: String, limit: UInt, offset: UInt): List<MailRow> {
        searchCalls += Triple(accountId, query, offset)
        val snapshot = mail.filter { (accountId == null || accountId == it.account) && it.subject.contains(query) }
            .drop(offset.toInt()).take(limit.toInt())
        searchGate?.await()
        check(!rejectSearch) { "Fixture search refused" }
        return snapshot
    }
    // An in-memory planner for PlannerModelTest; core's own rules are tested in Rust.
    val todoLists = mutableListOf(TodoList(1, "Tasks", true))
    val tasks = mutableListOf<Todo>()
    val addedTodos = mutableListOf<Triple<Long, String, String?>>()
    val agendaCalls = mutableListOf<Pair<String, UInt>>()
    var events = emptyList<AgendaItem>()
    var connected = false
    var rejectPlanner = false
    override suspend fun addTodo(list: Long, title: String, dueDate: String?): Todo {
        check(!rejectPlanner) { "Fixture task refused" }
        addedTodos += Triple(list, title, dueDate)
        return Todo((tasks.maxOfOrNull { it.id } ?: 0) + 1, list, title, dueDate, false, false, null).also { tasks += it }
    }
    override suspend fun addTodoList(name: String): TodoList =
        TodoList((todoLists.maxOf { it.id }) + 1, name, false).also { todoLists += it }
    /** Holds the next agenda call until completed; [agendaFailure] then throws it. */
    var agendaGate: CompletableDeferred<Unit>? = null
    var agendaFailure: String? = null
    override suspend fun agenda(startDay: String, days: UInt): List<AgendaItem> {
        agendaCalls += startDay to days
        agendaGate?.let { gate -> agendaGate = null; gate.await(); agendaFailure?.let { error(it) } }
        return events
    }
    override suspend fun calendarConnected(): Boolean = connected
    var calendarAccess: List<MailAccount> = emptyList()
    override suspend fun calendarAccessNeeded(): List<MailAccount> = calendarAccess
    var granted = false
    override suspend fun calendarGranted(): Boolean = granted
    var tasksAccess: List<MailAccount> = emptyList()
    override suspend fun tasksAccessNeeded(): List<MailAccount> = tasksAccess
    var calendars = emptyList<EventCalendar>()
    override suspend fun eventCalendars(): List<EventCalendar> = calendars
    val createdEvents = mutableListOf<Triple<String, String, EventForm>>()
    val demoEvents = mutableListOf<EventForm>()
    var rejectEvent: String? = null
    /** Holds every createEvent call until completed. */
    var eventGate: CompletableDeferred<Unit>? = null
    override suspend fun createEvent(accountId: String, calendar: String, form: EventForm) {
        eventGate?.await()
        rejectEvent?.let { throw MailException.Failed(it) }
        createdEvents += Triple(accountId, calendar, form)
    }
    override suspend fun addDemoEvent(form: EventForm) { demoEvents += form }
    override suspend fun emailGuests(event: AgendaItem): List<String> = emptyList()
    override suspend fun editTodo(id: Long, title: String?, changeDue: Boolean, dueDate: String?) {
        val index = tasks.indexOfFirst { it.id == id }
        val task = tasks[index]
        tasks[index] = task.copy(title = title ?: task.title, due = if (changeDue) dueDate else task.due)
    }
    override suspend fun deleteTodo(id: Long) { tasks.removeAll { it.id == id } }
    override suspend fun todoMail(id: Long): Long? = null
    override suspend fun mailCounts(): List<MailCounts> = listOf(MailCounts("fixture", 7u, 2u))
    override suspend fun setTodoDone(id: Long, done: Boolean) {
        check(!rejectPlanner) { "Fixture task refused" }
        tasks.replaceAll { if (it.id == id) it.copy(done = done) else it }
    }
    override suspend fun today(unreadLimit: UInt): TodaySummary = TodaySummary("2026-11-14", events, tasks.filter { !it.done },
        mail.count { it.unread }.toUInt(), mail.filter { it.unread }.take(unreadLimit.toInt()))
    override suspend fun todoLists(): List<TodoList> = todoLists.toList()
    // Open first, as core orders them.
    /** Holds the next `todos` call after it took its snapshot, once. */
    var todosGate: CompletableDeferred<Unit>? = null
    override suspend fun todos(list: Long, includeDone: Boolean): List<Todo> {
        val snapshot = tasks.filter { it.list == list && (includeDone || !it.done) }.sortedBy { it.done }
        todosGate?.let { todosGate = null; it.await() }
        return snapshot
    }

    override fun laterChoices() = listOf(LaterChoice("Later: this evening 18:00", 18_000),
        LaterChoice("Later: tomorrow 08:00", 86_400), LaterChoice("Later: next week, Monday 08:00", 604_800))
    val queued = mutableMapOf<String, LocalDraft>()
    override suspend fun undoSend(id: String): Boolean {
        val restored = queued.remove(id) ?: return false
        saved[id] = restored
        return true
    }
    val saved = mutableMapOf<String, LocalDraft>()
    val replyIds = mutableMapOf<String, Long?>()
    var saveCalls = 0
    var saveGate: CompletableDeferred<Unit>? = null
    var rejectSave = false
    var rejectDelete = false
    var rejectDraftList = false
    var draftListGate: CompletableDeferred<Unit>? = null
    override suspend fun localDrafts(): List<DraftRow> {
        val rows = saved.values.map { it.row() }
        draftListGate?.await()
        check(!rejectDraftList) { "draft list failed" }
        return rows
    }
    var onRestore: (() -> Unit)? = null
    override suspend fun localDraft(id: String): LocalDraft {
        onRestore?.invoke()
        return saved[id] ?: throw MailException.NotFound()
    }
    override suspend fun savedReply(id: Long): LocalDraft? = saved.values.firstOrNull {
        it.account == mail.first { row -> row.id == id }.account && it.inReplyTo == "<${id}>"
    }
    override suspend fun saveDraft(id: String, accountId: String, to: String, cc: String, bcc: String, subject: String, body: String,
        replyTo: Long?, attachments: List<SendAttachment>, quoted: QuotedMail?): DraftRow {
        saveCalls++
        saveGate?.await()
        check(!rejectSave) { "Fixture save refused" }
        replyIds[id] = replyTo ?: replyIds[id]
        val value = LocalDraft(id, accountId, to, cc, subject, body, replyIds[id]?.let { "<${it}>" }, emptyList(), attachments, bcc, quoted)
        saved[id] = value
        return value.row()
    }
    override suspend fun deleteDraft(id: String) { check(!rejectDelete) { "Fixture discard refused" }; saved.remove(id) }
    override suspend fun sendDraft(id: String): String {
        val draft = saved.getValue(id)
        val result = send(draft.account, listOf(draft.to), listOf(draft.cc), draft.subject, draft.body, replyIds[id], draft.attachments)
        queued[id] = draft
        saved.remove(id)
        return result
    }
    var mail = emptyList<MailRow>()
    var due: Long? = null
    var pageCalls = 0
    var pageGate: CompletableDeferred<Unit>? = null
    var messageGate: CompletableDeferred<Unit>? = null
    var messageStarted: CompletableDeferred<Unit>? = null
    val messageThreads = mutableListOf<Thread>()
    var markReadThread: Thread? = null
    var readGate: CompletableDeferred<Unit>? = null
    val readCalls = mutableListOf<Pair<Long, Boolean>>()
    var actionGate: CompletableDeferred<Unit>? = null
    val deleted = mutableListOf<Long>()
    var laterThread: Thread? = null
    var replyGate: CompletableDeferred<Unit>? = null
    var preparedAttachments = emptyList<SendAttachment>()
    var preparedQuote: QuotedMail? = null
    val composeKinds = mutableListOf<ComposeKind>()
    var rejectCompose = false
    var syncGate: CompletableDeferred<Unit>? = null
    var rejectRead = false
    var rejectSend = false
    var rejectSync = false
    var rejectAction = false
    val sent = mutableListOf<ComposeDraft>()
    var snoozed: Pair<List<Long>, Long>? = null
    var accountName = "Fixture"
    var accountNickname: String? = null
    var noAccounts = false
    var otherAccounts = emptyList<MailAccount>()
    override suspend fun accounts() = if (noAccounts) emptyList() else listOf(
        MailAccount("fixture", "fixture@example.test", accountName, nickname = accountNickname, label = accountNickname ?: "fixture@example.test")
    ) + otherAccounts
    override suspend fun setAccountNickname(accountId: String, nickname: String): MailAccount {
        accountNickname = nickname.trim().ifEmpty { null }
        return accounts().first { it.id == accountId }
    }
    override suspend fun setAccountName(accountId: String, name: String): MailAccount {
        accountName = name.trim().ifEmpty { "fixture@example.test" }
        return accounts().single()
    }
    var folderList = emptyList<MailFolder>()
    var folderRows = emptyMap<Long, List<MailRow>>()
    override suspend fun folders(accountId: String?) = folderList.filter { accountId == null || it.account == accountId }
    override suspend fun folderMail(folderId: Long, limit: UInt, offset: UInt) =
        folderRows[folderId].orEmpty().drop(offset.toInt()).take(limit.toInt())
    val moved = mutableListOf<Pair<List<Long>, Long>>()
    override suspend fun moveToFolder(ids: List<Long>, folderId: Long): List<MailChange> {
        check(!rejectAction); moved += ids to folderId
        removed += mail.filter { it.id in ids }; mail = mail.filterNot { it.id in ids }
        return ids.map { change(it).copy(toFolder = folderId) }
    }
    val created = mutableListOf<Pair<String, String>>()
    override suspend fun createFolder(accountId: String, name: String): MailFolder {
        check(!rejectAction) { "A folder with this name already exists" }
        created += accountId to name
        return MailFolder(20L + created.size, accountId, name, name, 0u, 0u).also { folderList = folderList + it }
    }
    val emptied = mutableListOf<String?>()
    override suspend fun emptyTrash(accountId: String?) { emptied += accountId; check(!rejectAction) { "Fixture empty refused" } }
    override suspend fun mailbox(accountId: String?, mailbox: Mailbox, limit: UInt, offset: UInt): List<MailRow> {
        pageCalls++
        val snapshot = mail.filter { accountId == null || accountId == it.account }.drop(offset.toInt()).take(limit.toInt())
        pageGate?.await()
        return snapshot
    }
    override suspend fun inbox(limit: UInt, offset: UInt) = mailbox(null, Mailbox.INBOX, limit, offset)
    override suspend fun nextSnooze() = due
    override suspend fun sendFailures() = emptyList<SendFailure>()
    override fun cancelBackgroundSync() {}
    override suspend fun cleanUpStore() = true
    override suspend fun backgroundSync(): List<MailRow> { syncAll(); return emptyList() }
    var syncs = 0
    override suspend fun syncAllWithProgress(progress: SyncProgress?) {
        progress?.inboxSynced(false)
        try { syncAll() } finally { progress?.inboxSynced(true) }
    }
    override suspend fun syncAll() { syncs++; syncGate?.await(); check(!rejectSync) { "Fixture sync refused" } }
    var googleGate: CompletableDeferred<Unit>? = null
    var onGoogleSync: ((String) -> Unit)? = null
    val googleSyncs = mutableListOf<String>()
    override suspend fun syncGoogle(accountId: String) { googleSyncs += accountId; googleGate?.await(); onGoogleSync?.invoke(accountId) }
    val mailOnlySyncs = mutableListOf<String>()
    override suspend fun syncMailWithProgress(accountId: String, progress: SyncProgress) {
        mailOnlySyncs += accountId
        syncAllWithProgress(progress)
    }
    override suspend fun sync(accountId: String) = syncAll()
    var conversationIds = emptyList<Long>()
    override suspend fun conversation(messageId: Long) = (conversationIds.ifEmpty { listOf(messageId) }).map { message(it) }
    override suspend fun message(id: Long): MailMessage {
        messageThreads += Thread.currentThread()
        val body = bodies[id] ?: ("body" to "<p>body</p>")
        val result = MailMessage(mail.first { it.id == id }, body.first, body.second, emptyList())
        val gate = messageGate
        messageStarted?.complete(Unit)
        gate?.await()
        messageThreads += Thread.currentThread()
        return result
    }
    override suspend fun markRead(id: Long, read: Boolean) {
        markReadThread = Thread.currentThread()
        readCalls += id to read
        readGate?.await()
        check(!rejectRead) { "Fixture read refused" }
        mail = mail.map { if (it.id == id) it.copy(unread = !read) else it }
    }
    override suspend fun send(accountId: String, to: List<String>, cc: List<String>, subject: String, bodyMarkdown: String, replyTo: Long?, attachments: List<SendAttachment>): String {
        check(!rejectSend) { "Fixture enqueue refused" }
        sent += ComposeDraft(accountId, to.joinToString(","), cc.joinToString(","), subject, bodyMarkdown, replyTo, attachments = attachments)
        return "queued"
    }
    fun change(id: Long) = MailChange(id, "fixture", "m$id@example.test", 1, 2, null)
    val undone = mutableListOf<MailChange>()
    private val removed = mutableListOf<MailRow>()
    var unreachable: String? = null
    override suspend fun undo(changes: List<MailChange>) {
        check(changes.none { it.account == unreachable }) { "Fixture account out of reach" }
        undone += changes
        mail = (mail + removed.filter { row -> changes.any { it.id == row.id } }).sortedBy { it.id }
    }
    override suspend fun newMailBody(accountId: String) = if (accountId == "fixture") "\n\n-- \nFixture team" else ""
    override suspend fun signature(accountId: String) = ""
    override suspend fun signatureHtml(accountId: String) = false
    override suspend fun setSignature(accountId: String, text: String, html: Boolean) = Unit
    override suspend fun later(ids: List<Long>, untilUnix: Long): List<MailChange> {
        laterThread = Thread.currentThread()
        check(!rejectAction); snoozed = ids to untilUnix
        return ids.map(::change)
    }
    /** Each done call's ids; a call holding a refused id fails whole, as a refusing account would. */
    val doneCalls = mutableListOf<List<Long>>()
    var refusedIds = emptySet<Long>()
    override suspend fun done(ids: List<Long>): List<MailChange> {
        doneCalls += ids
        check(ids.none { it in refusedIds }) { "Fixture account refused" }
        val owners = mail.flatMap { row -> row.messageIds.map { it to row.account } }.toMap()
        check(!rejectAction); removed += mail.filter { it.id in ids }; mail = mail.filterNot { it.id in ids }
        return ids.map { change(it).copy(account = owners[it] ?: "fixture") }
    }
    override suspend fun delete(ids: List<Long>): List<MailChange> {
        actionGate?.await()
        check(!rejectAction)
        deleted += ids
        removed += mail.filter { it.id in ids }
        mail = mail.filterNot { it.id in ids }
        return ids.map(::change)
    }
    override suspend fun removeAccount(id: String) { mail = mail.filterNot { it.account == id } }
    override suspend fun removalNote(accountId: String) = "Your mail stays with your provider."
    override suspend fun retrySend(id: String) = Unit
    val unsubscribed = mutableListOf<Long>()
    override suspend fun unsubscribe(messageId: Long) {
        if (messageId == 2L) throw MailException.Failed("the list could not be reached")
        unsubscribed += messageId
    }
    override suspend fun replyDraft(id: Long): ReplyDraft = error("Reply must use composeDraft")
    override suspend fun composeDraft(id: Long, kind: ComposeKind): ReplyDraft {
        composeKinds += kind
        replyGate?.await()
        check(!rejectCompose) { "Fixture attachment fetch refused" }
        return ReplyDraft(mail.first { it.id == id }.account,
            if (kind == ComposeKind.FORWARD) "" else "sender@example.test",
            if (kind == ComposeKind.REPLY_ALL) "copy@example.test" else "",
            if (kind == ComposeKind.FORWARD) "Fwd: Subject" else "Re: Subject",
            "\n\n-- \nSignature\n\n> body", if (kind == ComposeKind.FORWARD) null else id, preparedAttachments, preparedQuote)
    }
    override suspend fun addAccount(email: String, password: String) = error("unused fixture operation")
    override suspend fun addAccountManual(email: String, password: String, imap: MailServer, smtp: MailServer) = error("unused fixture operation")
    override fun beginSignIn(provider: SignInProvider) = error("unused fixture operation")
    override fun beginCalendarAccess(accountId: String) = error("unused fixture operation")
    override fun beginSignInAgain(accountId: String) = error("unused fixture operation")
    var calendarGrant = false
    var redirects = listOf<String>()
    override suspend fun finishSignIn(callbackUrl: String): SignInResult {
        check(callbackUrl.endsWith("state=pending")) { "Sign-in was interrupted. Try again." }
        redirects += callbackUrl
        return SignInResult(MailAccount("fixture", "fixture@example.test", "Fixture"), calendarGrant)
    }
}

private fun LocalDraft.row() = DraftRow(id, account, to, subject, 42)
