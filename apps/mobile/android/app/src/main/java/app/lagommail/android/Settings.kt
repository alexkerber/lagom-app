package app.lagommail.android

import android.content.ActivityNotFoundException
import android.content.Intent
import android.net.Uri
import android.provider.Settings
import androidx.activity.compose.BackHandler
import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.lagommail.core.MailAccount
import kotlinx.coroutines.delay

/** The Mac's Settings page: Accounts, a row per account that
 *  opens its page (Nickname, Your name, Signature, Remove account), then General and About. From the mailbox menu's last item;
 *  the same page as iOS, without keyboard shortcuts. */
@Composable internal fun SettingsScreen(model: MailModel, close: () -> Unit) {
    val context = LocalContext.current
    var open by rememberSaveable { mutableStateOf<String?>(null) }
    val index = model.accounts.indexOfFirst { it.id == open }
    // A removed account's page closes: the list shows, and Back leaves Settings.
    BackHandler { if (index >= 0) open = null else close() }
    var removing by remember { mutableStateOf<MailAccount?>(null) }
    // The open editor survives rotation by its account's id; its text is saved in the dialog.
    var signing by rememberSaveable { mutableStateOf<String?>(null) }
    var editingNickname by rememberSaveable { mutableStateOf(false) }
    var naming by rememberSaveable { mutableStateOf<String?>(null) }
    var failed by remember { mutableStateOf<String?>(null) }
    fun open(intent: Intent) = try { context.startActivity(intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }
        catch (_: ActivityNotFoundException) { failed = "No app on this phone can open this." }
    // Resolved, so a removed account's editor closes and leaves Settings readable.
    val signature = model.accounts.firstOrNull { it.id == signing }
    // A Surface, not a Column: it takes every touch, so nothing reaches the list underneath.
    Surface(Modifier.fillMaxSize().then(if (signature != null) Modifier.clearAndSetSemantics {} else Modifier), color = lagom.bg) { Column(Modifier.fillMaxSize()) {
        // Material's full-screen surface: Close at the top left; an account's page has Back there instead.
        TopBar(Modifier.statusBarsPadding(), start = 4.dp) {
            if (index >= 0) LagomIconButton("Back to Settings", R.drawable.ic_chevron_left) { open = null }
            else {
                LagomIconButton("Close", R.drawable.ic_close, onClick = close)
                BarTitle("Settings", Modifier.weight(1f))
            }
        }
        Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).navigationBarsPadding().padding(16.dp),
            horizontalAlignment = Alignment.CenterHorizontally) {
            // The Mac's 600 dp column, centred on a tablet.
            Column(Modifier.widthIn(max = 600.dp).fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(32.dp)) {
                if (index >= 0) AccountPage(model, model.accounts[index], accountAccent(index), { nickname ->
                    editingNickname = nickname
                    naming = open
                }, { signing = it.id }, { removing = it })
                else {
                    Group("Accounts", "The email addresses in lagom. Only you see them.") {
                        model.accounts.forEachIndexed { at, account ->
                            if (at > 0) Hairline()
                            SettingsRow(account.label, detail = accountKind(account), mark = { Avatar(account, accountAccent(at), 32) }) { open = account.id }
                        }
                        if (model.accounts.isNotEmpty()) Hairline(16)
                        SettingsRow("Add account", chevron = false, tint = lagom.accent, enabled = model.core != null) {
                            model.accountForm = AccountForm(choosing = true)
                        }
                    }
                    Group("General") {
                        // The system owns the switch on a phone; the row opens it.
                        SettingsRow("Notifications for new mail", icon = R.drawable.ic_external) {
                            open(Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName))
                        }
                    }
                    Group("About", footer = {
                        val version = context.packageManager.getPackageInfo(context.packageName, 0).versionName.orEmpty()
                        Text("lagom $version", Modifier.padding(top = 8.dp), color = lagom.ink2, style = MaterialTheme.typography.bodySmall)
                        failed?.let { Text(it, Modifier.padding(top = 8.dp), color = lagom.danger, style = MaterialTheme.typography.bodySmall) }
                    }) {
                        About.forEachIndexed { at, (title, value, url) ->
                            if (at > 0) Hairline(16)
                            SettingsRow(title, value = value, icon = R.drawable.ic_external) { open(Intent(Intent.ACTION_VIEW, Uri.parse(url))) }
                        }
                    }
                }
            }
        }
    } }
    signature?.let { account -> SignatureScreen(model, account) { signing = null } }
    model.accounts.firstOrNull { it.id == naming }?.let { account -> NameDialog(model, account, editingNickname) { naming = null } }
    // The Mac's words: the question names the account, Keep is the way out.
    // Only on the open account's page: Back while the words load leaves the question behind.
    removing?.takeIf { it.id == open }?.let { account ->
        // The question waits for the account's words, so Remove never shows an early note.
        val note by produceState<String?>(null, account.id) { value = model.removalNote(account) }
        note?.let { words -> AlertDialog(onDismissRequest = { removing = null }, title = { Text("Remove ${account.email} from lagom?") },
            text = { Text(words) },
            // The way out of the review demo: its fixture store stays as it is and the real store opens again.
            confirmButton = { TextButton(onClick = { removing = null; if (model.review) context.setReviewDemo(false) else model.perform { model.remove(account) } }) { Text("Remove", color = lagom.danger) } },
            dismissButton = { TextButton(onClick = { removing = null }) { Text("Keep") } }) }
    }
}

/** The Mac's About rows, in its order. */
private val About = listOf(
    Triple("Source code", null, "https://github.com/alexkerber/lagom-app"),
    Triple("Licence", "MIT", "https://github.com/alexkerber/lagom-app/blob/main/LICENSE"),
    Triple("Privacy", null, "https://lagommail.app/privacy.html"),
    Triple("Support", null, "https://lagommail.app/support.html"),
)

/** "Personal · Email and password", as the Mac's row. */
internal fun accountKind(account: MailAccount): String =
    listOfNotNull(account.email.takeIf { account.nickname != null && account.label != it },
        account.displayName.takeIf { it != account.email && it != account.label }, account.kind)
        .filter { it.isNotEmpty() }.joinToString(" · ")

@Composable private fun AccountPage(model: MailModel, account: MailAccount, color: Color, name: (Boolean) -> Unit, sign: (MailAccount) -> Unit,
    remove: (MailAccount) -> Unit) {
    val context = LocalContext.current
    // A second tap while the browser opens would replace the pending sign-in and fail the first redirect.
    var opening by remember { mutableStateOf(false) }
    LaunchedEffect(opening) { if (opening) { delay(2_000); opening = false } }
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
        Avatar(account, color, 48)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(account.email, Modifier.semantics { heading() }, style = MaterialTheme.typography.titleLarge.copy(fontFamily = DisplayFace,
                fontWeight = FontWeight.Bold), maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (account.kind.isNotEmpty()) Text(account.kind, color = lagom.ink2, style = MaterialTheme.typography.bodySmall)
        }
    }
    Rows {
        SettingsRow("Nickname", detail = account.nickname ?: "Shown in lagom only.") { name(true) }
        Hairline(16)
        val named = account.displayName != account.email
        SettingsRow("Your name", detail = if (named) account.displayName else "Shown to the people you write to.") { name(false) }
        Hairline(16)
        SettingsRow("Signature", detail = "Added to new mail, replies and forwards.") { sign(account) }
    }
    if (account.canSignInAgain) Rows {
        SettingsRow(if (model.signingIn) "Connecting…" else "Sign in again", detail = "Use this when ${account.kind.removeSuffix(" account")} no longer accepts the saved sign-in.",
            chevron = false, enabled = !model.signingIn && !opening) { opening = true; model.startSignInAgain(context, account.id) }
    }
    Column {
        Rows { SettingsRow("Remove account", chevron = false,
            tint = lagom.danger) { remove(account) } }
        Text("Removes the account and its saved mail from this device. Your mail stays with your provider.", Modifier.padding(top = 8.dp),
            color = lagom.ink2, style = MaterialTheme.typography.bodySmall)
    }
}

/** A titled group: a mono label, an optional line, then its rows in one hairline frame. */
@Composable private fun Group(title: String, note: String? = null, footer: @Composable ColumnScope.() -> Unit = {},
    content: @Composable ColumnScope.() -> Unit) = Column {
    MonoLabel(title, Modifier.padding(bottom = if (note == null) 8.dp else 4.dp))
    note?.let { Text(it, Modifier.padding(bottom = 12.dp), color = lagom.ink2, style = MaterialTheme.typography.bodySmall) }
    Rows(content = content)
    footer()
}

/** One row: an optional mark, the title over an optional quiet line, a value, then a chevron or an icon. */
@Composable private fun SettingsRow(title: String, detail: String? = null, value: String? = null, mark: (@Composable () -> Unit)? = null,
    chevron: Boolean = true, @DrawableRes icon: Int? = null, tint: Color = lagom.ink, enabled: Boolean = true, onClick: () -> Unit) {
    Row(Modifier.fillMaxWidth().heightIn(min = if (mark == null && detail == null) 48.dp else 56.dp)
        .clickable(enabled = enabled, role = Role.Button, onClick = onClick).padding(horizontal = 16.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
        mark?.let { Box(Modifier.width(32.dp), contentAlignment = Alignment.Center) { it() } }
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(title, color = if (enabled) tint else lagom.ink2, fontSize = TextSize.body, lineHeight = TextSize.body * Leading,
                fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis)
            detail?.let { Text(it, color = lagom.ink2, style = MaterialTheme.typography.bodySmall, maxLines = 2, overflow = TextOverflow.Ellipsis) }
        }
        value?.let { Text(it, color = lagom.ink2, style = MaterialTheme.typography.bodyLarge) }
        when {
            icon != null -> LagomIcon(icon, size = 14.dp)
            chevron -> LagomIcon(R.drawable.ic_chevron_right, size = 14.dp)
        }
    }
}

/** The Mac's account mark: the initial in the account's colour on a tint of it. */
@Composable private fun Avatar(account: MailAccount, color: Color, side: Int) {
    Box(Modifier.size(side.dp).background(color.copy(alpha = 0.18f), CircleShape).clearAndSetSemantics {}, contentAlignment = Alignment.Center) {
        Text(account.label.firstOrNull { it.isLetterOrDigit() }?.uppercase().orEmpty(), color = color, fontFamily = DisplayFace,
            fontSize = (side * 0.42f).sp)
    }
}
