package app.yozma.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/** "123456" → "123 456", easier to compare at a glance. */
fun spacedCode(code: String) = if (code.length == 6) "${code.take(3)} ${code.drop(3)}" else code

/** What to say for the core's sync error. */
fun syncProblem(error: Throwable): String = when (error) {
    is app.yozma.core.SyncException.WrongCode -> t("sync.err.wrongCode")
    is app.yozma.core.SyncException.Offline -> t("sync.err.offline")
    is app.yozma.core.SyncException.SignedOut -> t("sync.err.signedOut")
    is app.yozma.core.SyncException.Full -> t("sync.err.full")
    is app.yozma.core.SyncException.Plan -> t("sync.locked")
    else -> t("sync.err.failed")
}

@Composable
private fun CodeField(value: String, onChange: (String) -> Unit, hint: String, digits: Boolean) {
    OutlinedTextField(
        value = value,
        onValueChange = onChange,
        label = { Text(hint, style = Yozma.Small) },
        textStyle = Yozma.Body,
        singleLine = true,
        keyboardOptions = if (digits) KeyboardOptions(keyboardType = KeyboardType.Number) else KeyboardOptions.Default,
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(12.dp),
        colors = OutlinedTextFieldDefaults.colors(
            focusedBorderColor = Yozma.Green,
            unfocusedBorderColor = Yozma.LineStrong,
            cursorColor = Yozma.Green,
            focusedLabelColor = Yozma.Green,
            focusedContainerColor = Yozma.Paper,
            unfocusedContainerColor = Yozma.Paper,
        ),
    )
}

@Composable
private fun Action(text: String, enabled: Boolean = true, onClick: () -> Unit) {
    Text(
        text,
        style = Yozma.Label.copy(color = if (enabled) Yozma.Green else Yozma.Faint),
        modifier = Modifier.clickable(enabled = enabled, onClick = onClick).padding(vertical = 10.dp),
    )
}

/**
 * The history on every device of the account, Plus and Pro, sealed on the phone before it leaves.
 * The first device makes the key and a recovery code; every other device is approved by one with
 * the key, after the person checks both show the same six digits, or opens with the code.
 */
@Composable
fun HistorySyncGroup(state: AppState, actions: Actions) {
    LaunchedEffect(Unit) { actions.loadHistorySync() }
    val sync = state.historySync ?: return
    var typed by remember { mutableStateOf("") }
    var confirmReset by remember { mutableStateOf(false) }
    val digits = remember { mutableStateOf(mapOf<String, String>()) }
    val on = sync.state == "on" || sync.state == "waiting"

    Text(t("sync.section").uppercase(), style = Yozma.Overline, modifier = Modifier.padding(start = 6.dp, top = 22.dp, bottom = 8.dp))
    CardBox(padding = 16.dp) {
        state.syncProblem?.let { Text(it, style = Yozma.Small.copy(color = Yozma.Ink), modifier = Modifier.padding(bottom = 6.dp)) }
        if (sync.state == "not_on_plan") {
            Text(t("sync.title"), style = Yozma.Body)
            Text(t("sync.locked"), style = Yozma.Small)
            Action(t("settings.plans")) { actions.openUrl("https://yozma.app/#pricing") }
            return@CardBox
        }
        Toggle(t("sync.title"), on) { wanted -> if (!state.syncBusy) if (wanted) actions.turnOnHistorySync() else actions.turnOffHistorySync() }
        Text(t("sync.hint"), style = Yozma.Small, modifier = Modifier.padding(bottom = 8.dp))

        if (sync.state == "waiting") {
            Text(t("sync.waitingTitle"), style = Yozma.Label)
            Text(t("sync.waitingHint"), style = Yozma.Small)
            Text(spacedCode(sync.code ?: ""), style = Yozma.Heading.copy(fontSize = 30.sp), modifier = Modifier.padding(vertical = 8.dp))
            Spacer(Modifier.height(8.dp))
            Text(t("sync.recoverTitle"), style = Yozma.Label)
            Text(t("sync.recoverHint"), style = Yozma.Small, modifier = Modifier.padding(bottom = 6.dp))
            CodeField(typed, { typed = it }, "ABCD-EFGH-…", digits = false)
            Action(t("sync.recover"), enabled = !state.syncBusy && typed.count { it.isLetterOrDigit() } >= 32) {
                actions.recoverHistory(typed)
                typed = ""
            }
            Spacer(Modifier.height(6.dp))
            Text(t("sync.startOverHint"), style = Yozma.Small)
            Action(t("sync.startOver"), enabled = !state.syncBusy) { confirmReset = true }
        }

        if (sync.state == "on") {
            Text(t("sync.items", sync.items.toLong()), style = Yozma.Label)
            sync.limitItems?.let { Text(t("sync.limit", it.toLong()), style = Yozma.Small) }
            sync.waiting.forEach { device ->
                Spacer(Modifier.height(12.dp))
                Text(t("sync.approveTitle", device.platform), style = Yozma.Label)
                Text(t("sync.approveHint"), style = Yozma.Small, modifier = Modifier.padding(bottom = 6.dp))
                val entered = digits.value[device.deviceId] ?: ""
                CodeField(entered, { digits.value = digits.value + (device.deviceId to it) }, "123 456", digits = true)
                val clean = entered.filter { it.isDigit() }
                Action(t("sync.approve"), enabled = !state.syncBusy && clean.length == 6) { actions.approveHistoryDevice(device.deviceId, clean) }
            }
            Spacer(Modifier.height(12.dp))
            Text(t("sync.codeTitle"), style = Yozma.Label)
            Text(t(if (sync.recovery) "sync.codeHint" else "sync.codeMissing"), style = Yozma.Small)
            Action(t("sync.newCode"), enabled = !state.syncBusy) { actions.newRecoveryCode() }
        }
    }

    state.recoveryCode?.let { code ->
        AlertDialog(
            onDismissRequest = {},
            containerColor = Yozma.Paper,
            title = { Text(t("sync.recoveryTitle"), style = Yozma.Heading) },
            text = {
                Column {
                    Text(t("sync.recoveryBody"), style = Yozma.Body)
                    Spacer(Modifier.height(12.dp))
                    SelectionContainer { Text(code, style = Yozma.Body.copy(fontFamily = FontFamily.Monospace, fontSize = 17.sp)) }
                }
            },
            confirmButton = {
                Text(t("sync.recoverySaved"), style = Yozma.Label.copy(color = Yozma.Green), modifier = Modifier.clickable { state.recoveryCode = null }.padding(12.dp))
            },
            dismissButton = {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(t("files.copy"), style = Yozma.Label.copy(color = Yozma.Muted), modifier = Modifier.clickable { actions.copy(code) }.padding(12.dp))
                }
            },
        )
    }
    if (confirmReset) {
        AlertDialog(
            onDismissRequest = { confirmReset = false },
            containerColor = Yozma.Paper,
            title = { Text(t("sync.startOverTitle"), style = Yozma.Heading) },
            text = { Text(t("sync.startOverHint"), style = Yozma.Body) },
            confirmButton = {
                Text(
                    t("sync.startOverConfirm"),
                    style = Yozma.Label.copy(color = Yozma.Green),
                    modifier = Modifier.clickable {
                        confirmReset = false
                        actions.startHistoryOver()
                    }.padding(12.dp),
                )
            },
            dismissButton = { Text(t("common.cancel"), style = Yozma.Label.copy(color = Yozma.Muted), modifier = Modifier.clickable { confirmReset = false }.padding(12.dp)) },
        )
    }
}
