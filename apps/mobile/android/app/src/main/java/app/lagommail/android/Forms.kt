package app.lagommail.android

import android.content.ContentResolver
import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import app.lagommail.core.*
import kotlinx.coroutines.CancellationException

@OptIn(ExperimentalMaterial3Api::class)
@Composable internal fun ComposeScreen(model: MailModel, draft: ComposeDraft) {
    // While the screen animates out the model holds no draft; an edit then must not reopen it.
    val live = model.draft?.id == draft.id
    fun edit(next: ComposeDraft) { if (model.draft?.id == next.id) model.draft = next }
    var cancelling by remember(draft.id) { mutableStateOf(false) }
    var contactsAccount by remember(draft.id) { mutableStateOf<String?>(null) }
    var contactsError by remember(draft.id) { mutableStateOf<String?>(null) }
    LaunchedEffect(draft.id, draft.account) {
        contactsAccount = null
        contactsError = null
        try {
            model.core?.refreshContacts(draft.account)
            contactsAccount = draft.account
        } catch (cancelled: CancellationException) { throw cancelled }
        catch (_: Exception) { contactsError = "Could not load contacts. Enter an address to continue." }
    }
    val resolver = LocalContext.current.contentResolver
    val add = { uris: List<Uri> -> if (uris.isNotEmpty()) model.perform { model.attach { uris.map { resolver.attachment(it) } } } }
    val files = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { add(it) }
    val media = rememberLauncherForActivityResult(ActivityResultContracts.PickMultipleVisualMedia()) { add(it) }
    var attachMenu by remember { mutableStateOf(false) }
    // Back keeps the draft, as closing the sheet does on iOS; Cancel still asks.
    // Enabled on `live` alone: disabling the handler cancels its running close, which could leave the screen shrunk.
    val back = rememberBackPreview(enabled = live) {
        model.perform { model.closeCompose(discard = false) }.join()
        model.draft != null
    }
    // While a send or save runs, back does nothing rather than leaving the app. Added last, so it wins.
    BackHandler(live && model.sending) {}
    if (cancelling) {
        AlertDialog(onDismissRequest = { cancelling = false }, title = { Text("Save draft?") },
            confirmButton = { TextButton(enabled = !model.sending, modifier = Modifier.heightIn(min = 48.dp), onClick = {
                cancelling = false; model.perform { model.closeCompose(discard = false) }
            }) { Text("Keep draft") } },
            dismissButton = { TextButton(enabled = !model.sending, modifier = Modifier.heightIn(min = 48.dp), onClick = {
                cancelling = false; model.perform { model.closeCompose(discard = true) }
            }) { Text("Discard") } })
    }
    // The desktop compose sheet: a bar with Cancel, the title, Attach and Send; then From, To, Cc, Subject lines and the body.
    Scaffold(Modifier.backPreview(back), containerColor = lagom.bg, topBar = {
        TopBar(Modifier.statusBarsPadding(), start = 4.dp, end = 12.dp) {
            LagomIconButton("Cancel", R.drawable.ic_close, enabled = !model.sending) { cancelling = true }
            BarTitle(draft.title, Modifier.weight(1f))
            Box {
                LagomIconButton("Attach", R.drawable.ic_attachment, enabled = !model.sending && !model.attaching) { attachMenu = true }
                DropdownMenu(attachMenu, { attachMenu = false }) {
                    DropdownMenuItem(text = { Text("Files") }, onClick = { attachMenu = false; files.launch(arrayOf("*/*")) })
                    DropdownMenuItem(text = { Text("Photos") }, onClick = {
                        attachMenu = false; media.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageAndVideo))
                    })
                }
            }
            HouseButton(if (model.sending) "Queuing…" else "Send", R.drawable.ic_send, primary = true,
                enabled = !model.sending && !model.attaching && (draft.to.isNotBlank() || draft.cc.isNotBlank() || draft.bcc.isNotBlank()) && draft.account.isNotBlank(),
                onClick = { model.perform { model.send() } })
        }
    }) { padding ->
        Column(Modifier.fillMaxSize().padding(padding).imePadding().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp)) {
            var fromMenu by remember { mutableStateOf(false) }
            Box {
                // Changing sender mid-read would give the draft a new id and drop the pending files.
                val fixed = draft.isReply || draft.restored
                FieldRow("From", Modifier.clickable(enabled = !model.sending && !model.attaching && !fixed, role = Role.Button) { fromMenu = true }
                    .semantics(mergeDescendants = true) {}) {
                    Text(model.accounts.find { it.id == draft.account }?.email.orEmpty(), maxLines = 1, overflow = TextOverflow.Ellipsis)
                    if (!fixed) LagomIcon(R.drawable.ic_chevron, Modifier.padding(start = 4.dp), size = 14.dp)
                }
                DropdownMenu(fromMenu, { fromMenu = false }) {
                    model.accounts.forEach { account ->
                        DropdownMenuItem(text = { Text(account.labelWithEmail) },
                            onClick = { fromMenu = false; model.perform { model.changeComposeAccount(account.id) } })
                    }
                }
            }
            RecipientField("To", draft.to, !model.sending, model.core, draft.account, contactsAccount == draft.account) { edit(draft.copy(to = it)) }
            RecipientField("Cc", draft.cc, !model.sending, model.core, draft.account, contactsAccount == draft.account) { edit(draft.copy(cc = it)) }
            if (draft.showBcc) RecipientField("Bcc", draft.bcc, !model.sending, model.core, draft.account, contactsAccount == draft.account) { edit(draft.copy(bcc = it)) }
            contactsError?.let { Text(it, Modifier.padding(vertical = 6.dp), color = lagom.danger, style = MaterialTheme.typography.bodySmall) }
            FieldRow("Subject") {
                LineInput(draft.subject, { edit(draft.copy(subject = it)) }, !model.sending, "Subject",
                    MaterialTheme.typography.bodyLarge.copy(fontWeight = FontWeight.SemiBold))
            }
            if (draft.attachments.isNotEmpty() || model.attaching) {
                Row(Modifier.horizontalScroll(rememberScrollState()).padding(vertical = 8.dp), horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically) {
                    draft.attachments.forEachIndexed { index, file ->
                        Row(Modifier.background(lagom.subtle, RoundedCornerShape(50)).padding(start = 10.dp), verticalAlignment = Alignment.CenterVertically) {
                            LagomIcon(R.drawable.ic_attachment, size = 16.dp)
                            Text(file.filename, Modifier.padding(start = 4.dp).widthIn(max = 180.dp), maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                                style = MaterialTheme.typography.bodySmall)
                            LagomIconButton("Remove ${file.filename}", R.drawable.ic_close, enabled = !model.sending) { model.removeAttachment(index) }
                        }
                    }
                    if (model.attaching) CircularProgressIndicator(Modifier.size(20.dp), color = lagom.ink2, strokeWidth = 2.dp)
                }
                if (draft.attachmentsTooLarge) Text("Over 20 MB. Some mail servers refuse mail this large.", Modifier.padding(bottom = 6.dp), maxLines = 1,
                    overflow = TextOverflow.Ellipsis, color = lagom.ink2, style = MaterialTheme.typography.bodySmall)
            }
            Box(Modifier.fillMaxWidth().padding(vertical = 12.dp)) {
                val body = MaterialTheme.typography.bodyLarge.copy(fontSize = TextSize.body, lineHeight = TextSize.body * ReadingLeading)
                if (draft.body.isEmpty()) Text("Message · Markdown supported", Modifier.clearAndSetSemantics {}, color = lagom.ink2, style = body)
                BasicTextField(draft.body, { edit(draft.copy(body = it)) }, Modifier.fillMaxWidth().heightIn(min = 240.dp).semantics { contentDescription = "Message body" },
                    enabled = !model.sending, textStyle = body.copy(color = lagom.ink), cursorBrush = SolidColor(lagom.accent))
            }
            draft.quoted?.let { quoted ->
                // Always open, a reopened draft too; Hide only folds it for this sheet.
                var open by remember(draft.id) { mutableStateOf(true) }
                QuoteRow(open) { open = !open }
                // The reading pane's web view and document: the same sanitized HTML and the same blocks on remote content.
                if (open) Box(Modifier.fillMaxWidth().height(280.dp).padding(bottom = 12.dp).clip(RoundedCornerShape(8.dp))
                    .border(1.dp, lagom.line, RoundedCornerShape(8.dp)).semantics { contentDescription = "Quoted message" }) {
                    MailHtml(messageId = 0, html = quoted.html)
                }
            }
        }
    }
}

/** The quiet "··· Hide quoted message" row under the editor: it folds or opens the quote in place. The quote always goes with the reply. */
@Composable private fun QuoteRow(open: Boolean, toggle: () -> Unit) {
    Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).clickable(role = Role.Button, onClickLabel = if (open) "Hide quoted message" else "Show quoted message", onClick = toggle),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Text("···", color = lagom.ink2, style = MaterialTheme.typography.bodySmall.copy(fontFamily = LabelFace))
        Text(if (open) "Hide quoted message" else "Quoted message", color = lagom.ink2, style = MaterialTheme.typography.bodySmall)
    }
}

// shortcut: reads the whole file into memory with no cap, add a hard limit if people pick very large videos.
private fun ContentResolver.attachment(uri: Uri): SendAttachment {
    val name = query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { if (it.moveToFirst()) it.getString(0) else null }
    val data = requireNotNull(openInputStream(uri)) { "Could not open the file" }.use { it.readBytes() }
    return pickedAttachment(name, getType(uri), data)
}

@Composable private fun RecipientField(label: String, value: String, enabled: Boolean, core: LagomCoreInterface?, account: String,
                                      contactsReady: Boolean, change: (String) -> Unit) {
    var focused by remember { mutableStateOf(false) }
    val focus = remember { FocusRequester() }
    // The String overload keeps the old caret after a pick; own the selection so it moves to the end.
    var field by remember { mutableStateOf(TextFieldValue(value, TextRange(value.length))) }
    if (field.text != value) field = TextFieldValue(value, TextRange(value.length))
    // Suggestions follow the caret: editing an earlier recipient must not complete the last one.
    val atEnd = field.selection.collapsed && field.selection.end == field.text.length
    val query = if (atEnd) recipientToken(value) else ""
    Column {
        FieldRow(label) {
            BasicTextField(field, { field = it; if (it.text != value) change(it.text) }, enabled = enabled, singleLine = true,
                textStyle = MaterialTheme.typography.bodyLarge.copy(color = lagom.ink), cursorBrush = SolidColor(lagom.accent),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Email, autoCorrectEnabled = false),
                modifier = Modifier.focusRequester(focus).onFocusChanged { focused = it.isFocused }.fillMaxWidth().semantics { contentDescription = label })
        }
        if (focused && enabled && contactsReady && query.isNotEmpty()) {
            core?.suggestContacts(account, query)?.forEach { contact ->
                Column(Modifier.fillMaxWidth().heightIn(min = 48.dp)
                    .semantics(mergeDescendants = true) { contentDescription = "${contact.name}, ${contact.address}" }
                    .clickable(role = Role.Button, onClickLabel = "Add recipient") {
                        val next = recipientToken(value, contact.recipient)
                        field = TextFieldValue(next, TextRange(next.length))
                        change(next)
                        focus.requestFocus()
                    }.padding(start = 80.dp, top = 6.dp, bottom = 6.dp), verticalArrangement = Arrangement.Center) {
                    if (contact.name.isNotEmpty()) Text(contact.name)
                    Text(contact.address, color = lagom.ink2, style = MaterialTheme.typography.bodySmall)
                }
            }
        }
    }
}

/** One labelled line, desktop compose `field`: a quiet label, the control, a hairline under. */
@Composable internal fun FieldRow(label: String, modifier: Modifier = Modifier, content: @Composable RowScope.() -> Unit) {
    Row(modifier.fillMaxWidth().heightIn(min = 52.dp).drawHairline(lagom.line), verticalAlignment = Alignment.CenterVertically) {
        Text(label, Modifier.width(80.dp).clearAndSetSemantics {}, color = lagom.ink2, style = MaterialTheme.typography.bodySmall)
        content()
    }
}

/** A plain one-line field for a [FieldRow], with a quiet hint while it is empty. */
@Composable internal fun RowScope.LineInput(value: String, change: (String) -> Unit, enabled: Boolean, label: String,
    style: TextStyle = MaterialTheme.typography.bodyLarge, modifier: Modifier = Modifier, hint: String? = null,
    keyboard: KeyboardOptions = KeyboardOptions.Default, actions: KeyboardActions = KeyboardActions.Default) =
    BasicTextField(value, change, modifier.weight(1f).semantics { contentDescription = label }, enabled = enabled, singleLine = true,
        textStyle = style.copy(color = lagom.ink), cursorBrush = SolidColor(lagom.accent), keyboardOptions = keyboard, keyboardActions = actions,
        decorationBox = { inner -> Box { if (value.isEmpty() && hint != null) Text(hint, color = lagom.ink2, style = style, maxLines = 1); inner() } })

/** A many-line field under the rows, as Compose's body: a quiet hint while it is empty. */
@Composable internal fun AreaInput(value: String, change: (String) -> Unit, enabled: Boolean, hint: String, modifier: Modifier = Modifier,
    keyboard: KeyboardOptions = KeyboardOptions.Default) {
    Box(modifier.fillMaxWidth().padding(vertical = 12.dp)) {
        val style = MaterialTheme.typography.bodyLarge
        if (value.isEmpty()) Text(hint, Modifier.clearAndSetSemantics {}, color = lagom.ink2, style = style)
        BasicTextField(value, change, Modifier.fillMaxWidth().heightIn(min = 120.dp).semantics { contentDescription = hint },
            enabled = enabled, textStyle = style.copy(color = lagom.ink), cursorBrush = SolidColor(lagom.accent), keyboardOptions = keyboard)
    }
}

/** One choice of several as Material's segmented buttons, in the house's small radius, hairline and selection fill. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable internal fun <T> Segments(options: List<Pair<T, String>>, chosen: T, modifier: Modifier = Modifier, enabled: Boolean = true, choose: (T) -> Unit) {
    val c = lagom
    SingleChoiceSegmentedButtonRow(modifier) {
        options.forEachIndexed { index, (option, title) ->
            SegmentedButton(option == chosen, { choose(option) }, SegmentedButtonDefaults.itemShape(index, options.size, RoundedCornerShape(Radius.control)),
                enabled = enabled,
                colors = SegmentedButtonDefaults.colors(activeContainerColor = c.sel, activeContentColor = c.ink, activeBorderColor = c.line,
                    inactiveContainerColor = c.bg, inactiveContentColor = c.ink2, inactiveBorderColor = c.line),
                label = { Text(title, maxLines = 1) })
        }
    }
}

/** The full-screen forms on screen; the home's page bar and sidebar step aside while any is. */
internal val LocalOpenForms = staticCompositionLocalOf { mutableIntStateOf(0) }

/** Material's full-screen dialog, as Compose: Close at the top left, the title, the primary action at the top right,
 *  then the form's rows. It covers its page, which hides from TalkBack meanwhile. Back closes it too, unless [busy]. */
@Composable internal fun FormScreen(title: String, action: String, canAct: Boolean, busy: Boolean, close: () -> Unit, act: () -> Unit,
    content: @Composable ColumnScope.() -> Unit) {
    val forms = LocalOpenForms.current
    DisposableEffect(forms) { forms.intValue++; onDispose { forms.intValue-- } }
    BackHandler { if (!busy) close() }
    // A Surface takes every touch, so nothing reaches the page underneath.
    Surface(Modifier.fillMaxSize(), color = lagom.bg) {
        Column(Modifier.fillMaxSize()) {
            TopBar(Modifier.statusBarsPadding(), start = 4.dp, end = 12.dp) {
                LagomIconButton("Close", R.drawable.ic_close, enabled = !busy, onClick = close)
                BarTitle(title, Modifier.weight(1f))
                HouseButton(action, primary = true, enabled = canAct && !busy, onClick = act)
            }
            // Settings' reading width, so a tablet keeps each label near its value.
            Column(Modifier.fillMaxSize().imePadding().verticalScroll(rememberScrollState()).navigationBarsPadding()
                .padding(horizontal = 16.dp).padding(bottom = 16.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                Column(Modifier.widthIn(max = 600.dp).fillMaxWidth(), content = content)
            }
        }
    }
}

internal fun server(host: String, port: String, username: String, tls: Boolean): MailServer {
    val number = port.toIntOrNull()
    require(number != null && number in 1..65535) { "Ports must be numbers from 1 to 65535." }
    return MailServer(host.trim(), number.toUShort(), username.trim(), if (tls) TransportSecurity.TLS else TransportSecurity.START_TLS)
}

/** One Add account visit. `choosing` shows Choose your mail first; `fromList` is a form opened from it, whose Back
 *  returns there with a fresh form, so one kind's servers never meet the next kind's password. */
internal class AccountForm(val choosing: Boolean = false, val fromList: Boolean = false) {
    var email by mutableStateOf("")
    var password by mutableStateOf("")
    var passwordStep by mutableStateOf(false)
    var advanced by mutableStateOf(false)
    var imapHost by mutableStateOf("")
    var smtpHost by mutableStateOf("")
    var imapPort by mutableStateOf("993")
    var smtpPort by mutableStateOf("587")
    var imapUser by mutableStateOf("")
    var smtpUser by mutableStateOf("")
    var imapTls by mutableStateOf(true)
    var smtpTls by mutableStateOf(false)
    var connecting by mutableStateOf(false)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable internal fun AddAccountScreen(model: MailModel, form: AccountForm, close: () -> Unit) {
    with(form) {
        val outlook = !choosing && isOutlookAddress(email)
        val context = LocalContext.current
        BackHandler(model.accountForm === form) {
            if (!connecting) { password = ""; if (fromList) model.accountForm = AccountForm(choosing = true) else close() }
        }
        Scaffold(containerColor = lagom.bg, topBar = {
            TopBar(Modifier.statusBarsPadding(), start = 4.dp, end = 12.dp) {
                LagomIconButton("Cancel", R.drawable.ic_close, enabled = !connecting) { password = ""; close() }
                BarTitle("Add account", Modifier.weight(1f))
                if (!choosing && !outlook) HouseButton(if (passwordStep) "Sign in" else "Continue", primary = true,
                    enabled = !connecting && email.isNotBlank() && (!passwordStep || password.isNotEmpty()), onClick = {
                    if (!passwordStep) { passwordStep = true; imapUser = email; smtpUser = email }
                    // The documented review account: sample data, no server and no saved password.
                    else if (isReviewAddress(email)) { password = ""; context.setReviewDemo(true) }
                    else {
                        connecting = true
                        model.perform {
                            try {
                                require(!model.review) { REVIEW_ONLY }
                                val core = requireNotNull(model.core)
                                if (advanced) core.addAccountManual(email.trim(), password,
                                    server(imapHost, imapPort, imapUser, imapTls), server(smtpHost, smtpPort, smtpUser, smtpTls))
                                else core.addAccount(email.trim(), password)
                                password = ""
                                close()
                                model.reload()
                                model.sync()
                            } finally { connecting = false }
                        }
                    }
                })
            }
        }) { padding ->
            val providers = remember { listOf(SignInProvider.GOOGLE to "Google", SignInProvider.MICROSOFT to "Microsoft").filter { signInAvailable(it.first) } }
            if (choosing) Column(Modifier.fillMaxSize().padding(padding).verticalScroll(rememberScrollState()).padding(horizontal = 16.dp).padding(bottom = 16.dp)) {
                ChooseMailList(model, providers) { model.accountForm = AccountForm(fromList = true) }
            } else Column(Modifier.fillMaxSize().padding(padding).imePadding().verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Field("Email", email, !connecting, KeyboardType.Email) { email = it }
                if (outlook) {
                    if (providers.any { it.first == SignInProvider.MICROSOFT }) {
                        HouseButton("Sign in with Microsoft", primary = true, enabled = !connecting && !model.signingIn) {
                            model.startSignIn(context, SignInProvider.MICROSOFT)
                        }
                    } else Text("Outlook sign-in is not available in this build.")
                } else if (passwordStep) {
                    Field("Password", password, !connecting, KeyboardType.Password) { password = it }
                    Text("Gmail and iCloud need an app password, not your normal password.", color = lagom.ink2, style = MaterialTheme.typography.bodySmall)
                    Row { Checkbox(advanced, { advanced = it }, enabled = !connecting); Text("Advanced", Modifier.padding(top = 12.dp)) }
                    if (advanced) {
                        Text("Incoming mail", style = MaterialTheme.typography.titleMedium)
                        Field("Incoming mail server", imapHost, !connecting, hint = "imap.example.com") { imapHost = it }
                        Field("Incoming mail port", imapPort, !connecting, KeyboardType.Number) { imapPort = it }
                        Field("Incoming mail username", imapUser, !connecting) { imapUser = it }
                        SecurityChoice(imapTls, !connecting) { imapTls = it }
                        Text("Outgoing mail", style = MaterialTheme.typography.titleMedium)
                        Field("Outgoing mail server", smtpHost, !connecting, hint = "smtp.example.com") { smtpHost = it }
                        Field("Outgoing mail port", smtpPort, !connecting, KeyboardType.Number) { smtpPort = it }
                        Field("Outgoing mail username", smtpUser, !connecting) { smtpUser = it }
                        SecurityChoice(smtpTls, !connecting) { smtpTls = it }
                    }
                }
                if (afterWait(connecting)) LinearProgressIndicator(Modifier.fillMaxWidth())
            }
        }
    }
}

@Composable private fun Field(label: String, value: String, enabled: Boolean = true, keyboard: KeyboardType = KeyboardType.Text, hint: String? = null, change: (String) -> Unit) {
    OutlinedTextField(value, change, enabled = enabled, label = { Text(label) }, placeholder = hint?.let { { Text(it) } }, singleLine = true,
        keyboardOptions = KeyboardOptions(keyboardType = keyboard, autoCorrectEnabled = false),
        visualTransformation = if (keyboard == KeyboardType.Password) PasswordVisualTransformation() else VisualTransformation.None,
        modifier = Modifier.fillMaxWidth())
}
@Composable private fun SecurityChoice(tls: Boolean, enabled: Boolean, change: (Boolean) -> Unit) {
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        FilterChip(tls, { change(true) }, label = { Text("TLS") }, enabled = enabled)
        FilterChip(!tls, { change(false) }, label = { Text("STARTTLS") }, enabled = enabled)
    }
}

/** The desktop's per-account signature: added to new mail, replies and forwards. */
@Composable internal fun SignatureScreen(model: MailModel, account: MailAccount, close: () -> Unit) {
    // Saveable, so an edit not yet saved survives rotation; only a fresh screen loads the stored signature.
    var text by rememberSaveable(account.id) { mutableStateOf<String?>(null) }
    // The text is HTML source, not Markdown.
    var html by rememberSaveable(account.id) { mutableStateOf(false) }
    var saving by remember(account.id) { mutableStateOf(false) }
    LaunchedEffect(account.id) {
        if (text != null) return@LaunchedEffect
        try {
            val core = requireNotNull(model.core)
            html = core.signatureHtml(account.id)
            text = core.signature(account.id)
        }
        catch (cancelled: CancellationException) { throw cancelled }
        catch (e: Exception) { model.error = e.mailMessage(); close() }
    }
    FormScreen("Signature", "Save", canAct = text != null, busy = saving, close = close, act = {
        saving = true
        model.perform {
            try { requireNotNull(model.core).setSignature(account.id, text.orEmpty(), html); close() }
            finally { saving = false }
        }
    }) {
        FieldRow("Account") { Text(account.email, maxLines = 1, overflow = TextOverflow.Ellipsis) }
        FieldRow("Format") { Segments(listOf(false to "Markdown", true to "HTML"), html, Modifier.widthIn(max = 260.dp), text != null && !saving) { html = it } }
        Text(if (html) "Paste HTML from your signature tool. Scripts, forms and page styles are removed." else "Bold, links and lists with Markdown.",
            Modifier.padding(top = 10.dp), color = lagom.ink2, style = MaterialTheme.typography.bodySmall)
        // Autocorrect would rewrite tag names.
        AreaInput(text.orEmpty(), { text = it }, text != null && !saving, "Added to new mail, replies and forwards",
            keyboard = if (html) KeyboardOptions(autoCorrectEnabled = false) else KeyboardOptions.Default)
    }
}

@Composable internal fun NameDialog(model: MailModel, account: MailAccount, nickname: Boolean, close: () -> Unit) {
    var text by rememberSaveable(account.id, nickname) {
        mutableStateOf(if (nickname) account.nickname.orEmpty() else account.displayName.takeUnless { it == account.email }.orEmpty())
    }
    var saving by remember(account.id) { mutableStateOf(false) }
    AlertDialog(onDismissRequest = { if (!saving) close() }, title = { Text(if (nickname) "Nickname" else "Your name") }, text = {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(account.email, style = MaterialTheme.typography.bodySmall)
            OutlinedTextField(text, { text = it }, enabled = !saving, singleLine = true,
                label = { Text(if (nickname) "Shown in lagom only." else "Shown to the people you write to") },
                placeholder = { if (nickname) Text("For example Work") }, modifier = Modifier.fillMaxWidth())
        }
    }, confirmButton = {
        TextButton(enabled = !saving, modifier = Modifier.heightIn(min = 48.dp), onClick = {
            saving = true
            model.perform {
                try {
                    if (nickname) model.setNickname(account, text) else model.setName(account, text)
                    close()
                } finally { saving = false }
            }
        }) { Text("Save") }
    }, dismissButton = {
        TextButton(enabled = !saving, modifier = Modifier.heightIn(min = 48.dp), onClick = close) { Text("Cancel") }
    })
}

/** Desktop's "New folder": a name, then Create. A refusal shows core's words and keeps the name. */
@Composable internal fun NewFolderDialog(model: MailModel, request: NewFolder) {
    // The name survives a rotation; the busy state lives in the model with the call it guards.
    var name by rememberSaveable(request) { mutableStateOf("") }
    val saving = model.creatingFolder
    val close = { if (model.newFolder == request) model.newFolder = null }
    AlertDialog(onDismissRequest = { if (!saving) close() }, title = { Text("New folder") }, text = {
        OutlinedTextField(name, { name = it }, enabled = !saving, singleLine = true,
            label = { Text("Folder name") }, modifier = Modifier.fillMaxWidth())
    }, confirmButton = {
        TextButton(enabled = !model.folderActionsBusy, modifier = Modifier.heightIn(min = 48.dp), onClick = {
            model.perform { model.createFolder(request, name) }
        }) { Text("Create") }
    }, dismissButton = {
        TextButton(enabled = !saving, modifier = Modifier.heightIn(min = 48.dp), onClick = close) { Text("Cancel") }
    })
}
