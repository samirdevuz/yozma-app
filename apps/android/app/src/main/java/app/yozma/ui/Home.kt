package app.yozma.ui

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import android.content.Context
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.List
import androidx.compose.material.icons.filled.Create
import androidx.compose.material.icons.filled.Home
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.Star
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.yozma.Permissions
import app.yozma.R
import app.yozma.core.AccountInfo
import app.yozma.core.HistoryItem
import app.yozma.core.InsightSummary
import java.util.Calendar

/** One card in the carousel at the top of the home screen. */
private data class Card(
    val title: String,
    val body: String,
    val action: String?,
    /** Without this the button cannot work; shown first, on cream. */
    val blocking: Boolean,
    val onAction: () -> Unit = {},
)

/** What is wrong, most serious first. Read again every time the screen comes back. */
private fun problems(context: Context, state: AppState, actions: Actions): List<Card> = buildList {
    if (!state.signedIn) add(Card(t("card.signin.title"), t("card.signin.body"), t("signin.title"), true) { actions.goTo(Step.SIGN_IN) })
    if (!Permissions.microphone(context)) {
        add(Card(t("card.mic.title"), t("card.mic.body"), t("mic.action"), true) { actions.requestMicrophone() })
    }
    if (!Permissions.overlay(context)) {
        add(
            Card(t("card.overlay.title"), t("card.overlay.body"), t("common.toSettings"), true) {
                actions.openOverlaySettings()
            },
        )
    }
    if (!Permissions.accessibility(context)) {
        add(
            Card(t("card.a11y.title"), t("card.a11y.body"), t("card.a11y.action"), true) {
                actions.goTo(Step.DISCLOSURE)
            },
        )
    } else if (Permissions.accessibilityStuck(context)) {
        add(Card(t("stuck.title"), t("stuck.body"), t("guide.autostartOpen"), true) { actions.openAutostart() })
    }
    if (Permissions.essentials(context) && !state.bubbleOn) {
        add(Card(t("card.bubble.title"), t("card.bubble.body"), t("common.turnOn"), true) { actions.startBubble() })
    }
    if (!Permissions.battery(context)) {
        add(
            Card(t("battery.title"), t("card.battery.body"), t("common.allow"), false) {
                actions.openBatterySettings()
            },
        )
    }
    if (!Permissions.notifications(context)) {
        add(Card(t("card.notify.title"), t("card.notify.body"), t("common.allow"), false) { actions.requestNotifications() })
    }
    state.update?.let { update ->
        add(Card(t("update.title", update.version), t("update.body"), t("update.action"), false) { actions.openUrl(update.url) })
    }
}

fun spaced(value: Long): String = "%,d".format(value).replace(',', ' ')

/** Small figures under the banner: pace, time saved, streak, words on this phone. */
private fun tiles(insights: InsightSummary?): List<Pair<String, String>> = buildList {
    if (insights == null || insights.words == 0uL) return@buildList
    if (insights.pace > 0u) add(t("stats.pace", insights.pace) to t("stats.paceBody"))
    if (insights.savedMinutes > 0uL) add(t("stats.saved", insights.savedMinutes) to t("stats.savedBody"))
    if (insights.streakDays > 1u) add(t("stats.streak", insights.streakDays) to t("stats.streakBody"))
    add(t("stats.words", spaced(insights.words.toLong())) to t("stats.wordsBody"))
}

/** The app after setup: four tabs, settings behind the gear, a note open over everything. */
private enum class Screen { HOME, SETTINGS, NOTE, INVITE }

/**
 * Settings and a note slide in over home from the right and slide back out the same way, so it is
 * always clear which way "back" goes. Home itself fades back in underneath.
 */
@Composable
fun Main(state: AppState, actions: Actions) {
    val note = state.editingNote
    val screen = when {
        state.inviteOpen && state.invite != null -> Screen.INVITE
        state.settingsOpen -> Screen.SETTINGS
        note != null || state.creatingNote -> Screen.NOTE
        else -> Screen.HOME
    }
    AnimatedContent(
        targetState = screen,
        transitionSpec = {
            val opening = targetState != Screen.HOME
            if (opening) {
                (slideInHorizontally(tween(SCREEN_MS)) { it / 2 } + fadeIn(tween(SCREEN_MS))) togetherWith fadeOut(tween(SCREEN_MS / 2))
            } else {
                fadeIn(tween(SCREEN_MS)) togetherWith (slideOutHorizontally(tween(SCREEN_MS)) { it / 2 } + fadeOut(tween(SCREEN_MS)))
            }
        },
        label = "screen",
    ) { shown -> MainScreen(shown, state, actions) }
}

private const val SCREEN_MS = 300

@Composable
private fun MainScreen(screen: Screen, state: AppState, actions: Actions) {
    val note = state.editingNote
    when {
        screen == Screen.INVITE -> {
            BackHandler { state.inviteOpen = false }
            InviteScreen(state, actions)
        }
        screen == Screen.SETTINGS -> {
            BackHandler { state.settingsOpen = false }
            Settings(state, actions)
        }
        screen == Screen.NOTE -> {
            BackHandler {
                state.editingNote = null
                state.creatingNote = false
            }
            NoteEditor(state, actions, note)
        }
        else -> Backdrop {
            Column(Modifier.fillMaxSize()) {
                Row(
                    Modifier.statusBarsPadding().padding(start = 20.dp, end = 16.dp, top = 10.dp, bottom = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Image(
                        painterResource(R.mipmap.ic_launcher),
                        contentDescription = null,
                        modifier = Modifier.size(34.dp).clip(RoundedCornerShape(10.dp)),
                    )
                    Spacer(Modifier.width(10.dp))
                    Text("Yozma", style = Yozma.Heading, modifier = Modifier.weight(1f))
                    RoundIcon(onClick = { state.settingsOpen = true }) {
                        Icon(Icons.Filled.Settings, contentDescription = t("settings.title"), tint = Yozma.Ink)
                    }
                }
                Box(Modifier.weight(1f)) {
                    // Tabs slide toward the one chosen, as their order along the bottom reads.
                    AnimatedContent(
                        targetState = state.tab,
                        transitionSpec = {
                            val right = targetState.ordinal > initialState.ordinal
                            (slideInHorizontally(tween(TAB_MS)) { if (right) it / 4 else -it / 4 } + fadeIn(tween(TAB_MS))) togetherWith
                                (slideOutHorizontally(tween(TAB_MS)) { if (right) -it / 4 else it / 4 } + fadeOut(tween(TAB_MS / 2)))
                        },
                        label = "tab",
                    ) { tab ->
                        when (tab) {
                            Tab.HOME -> HomeTab(state, actions)
                            Tab.DICTIONARY -> DictionaryTab(state, actions)
                            Tab.SNIPPETS -> SnippetsTab(state, actions)
                            Tab.NOTES -> NotesTab(state, actions)
                            Tab.FILES -> FilesTab(state, actions)
                        }
                    }
                    state.toast?.let {
                        Text(
                            it,
                            style = Yozma.Body.copy(color = Yozma.Cream, fontSize = 15.sp),
                            modifier = Modifier
                                .align(Alignment.BottomCenter)
                                .padding(16.dp)
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(16.dp))
                                .background(Yozma.BarGreen)
                                .clickable { state.toast = null }
                                .padding(horizontal = 18.dp, vertical = 14.dp),
                        )
                    }
                }
                BottomTabs(state)
            }
        }
    }
}

private const val TAB_MS = 260

@Composable
private fun BottomTabs(state: AppState) {
    Row(
        Modifier
            .fillMaxWidth()
            .background(Yozma.Paper)
            .drawBehind { drawLine(Yozma.Line, Offset(0f, 0f), Offset(size.width, 0f), strokeWidth = 1.dp.toPx()) }
            .navigationBarsPadding()
            .padding(horizontal = 6.dp, vertical = 8.dp),
    ) {
        TabButton(state, Tab.HOME, Icons.Filled.Home, t("tab.home"))
        TabButton(state, Tab.DICTIONARY, Icons.AutoMirrored.Filled.List, t("tab.dictionary"))
        TabButton(state, Tab.SNIPPETS, Icons.Filled.Star, t("tab.snippets"))
        TabButton(state, Tab.NOTES, Icons.Filled.Create, t("tab.notes"))
        TabButton(state, Tab.FILES, Icons.Filled.PlayArrow, t("tab.files"))
    }
}

@Composable
private fun RowScope.TabButton(state: AppState, tab: Tab, icon: ImageVector, label: String) {
    val chosen = state.tab == tab
    Column(
        Modifier
            .weight(1f)
            .clip(RoundedCornerShape(14.dp))
            .clickable { state.tab = tab }
            .padding(vertical = 4.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Box(
            Modifier
                .clip(RoundedCornerShape(50))
                .background(if (chosen) Yozma.GreenSoft else Color.Transparent)
                .padding(horizontal = 18.dp, vertical = 5.dp),
        ) {
            Icon(icon, contentDescription = null, tint = if (chosen) Yozma.Green else Yozma.Faint, modifier = Modifier.size(22.dp))
        }
        Spacer(Modifier.height(3.dp))
        Text(
            label,
            style = Yozma.Small.copy(fontSize = 12.sp, color = if (chosen) Yozma.Green else Yozma.Muted),
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun HomeTab(state: AppState, actions: Actions) {
    val context = LocalContext.current
    // Reading the tick ties this to every return to the screen, when permissions may have changed.
    state.tick
    val issues = problems(context, state, actions)
    var reporting by remember { mutableStateOf<HistoryItem?>(null) }
    val days = state.library.history.groupBy { I18n.day(it.startedAtMs.toLong()) }

    LazyColumn(Modifier.fillMaxSize().padding(horizontal = 16.dp)) {
        item {
            Spacer(Modifier.height(4.dp))
            if (issues.isNotEmpty()) {
                val pager = rememberPagerState { issues.size }
                HorizontalPager(pager, pageSpacing = 12.dp) { page -> ProblemCard(issues[page]) }
                if (issues.size > 1) {
                    Spacer(Modifier.height(10.dp))
                    Dots(issues.size, pager.currentPage)
                }
                Spacer(Modifier.height(14.dp))
            }
            NoticeBanner(state.account)
            UsageBanner(state.account)
            state.invite?.let { InviteCard(it) { actions.openInvite() } }
            val figures = tiles(state.library.insights)
            if (figures.isNotEmpty()) {
                Spacer(Modifier.height(12.dp))
                figures.chunked(2).forEach { pair ->
                    Row(Modifier.fillMaxWidth().padding(bottom = 10.dp), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                        pair.forEach { (value, label) -> Tile(value, label, Modifier.weight(1f)) }
                        if (pair.size == 1) Spacer(Modifier.weight(1f))
                    }
                }
            }
            Spacer(Modifier.height(14.dp))
            Text(t("history.title"), style = Yozma.Heading, modifier = Modifier.padding(start = 4.dp, bottom = 4.dp))
        }
        if (days.isEmpty()) {
            item {
                CardBox(Modifier.padding(top = 8.dp)) {
                    Text(
                        if (state.library.retention == "never") t("history.neverKept") else t("history.empty"),
                        style = Yozma.Label,
                    )
                    Spacer(Modifier.height(6.dp))
                    Text(t("home.tip"), style = Yozma.Small.copy(fontSize = 14.sp, lineHeight = 20.sp))
                }
            }
        }
        days.forEach { (day, items) ->
            item(key = "day:$day") {
                Text(day.uppercase(), style = Yozma.Overline, modifier = Modifier.padding(start = 4.dp, top = 14.dp, bottom = 8.dp))
            }
            items(items, key = { it.id }) { item -> HistoryRow(item, actions) { reporting = item } }
        }
        item { Spacer(Modifier.height(20.dp)) }
    }

    reporting?.let { item ->
        TextDialog(
            title = t("report.title"),
            hint = t("report.hint"),
            initial = item.text.orEmpty(),
            confirm = t("report.send"),
            note = t("report.note"),
            onDismiss = { reporting = null },
        ) { expected ->
            actions.report(item, expected)
            reporting = null
        }
    }
}

/** The owner's announcement and a request to update, above everything else while they last. */
@Composable
private fun NoticeBanner(account: AccountInfo?) {
    val note = account?.announcement
    val place = account?.waitlistPosition
    if (account == null || (note == null && !account.updateRequired && place == null)) return
    val warn = account.maintenance || account.updateRequired
    Column(
        Modifier
            .fillMaxWidth()
            .padding(bottom = 12.dp)
            .clip(RoundedCornerShape(16.dp))
            .background(if (warn) Yozma.Notice else Yozma.Paper)
            .padding(14.dp),
    ) {
        if (place != null) {
            Text(t("notice.waitlistTitle"), style = Yozma.Label)
            Text(t("notice.waitlist", place.toLong()), style = Yozma.Body)
        }
        if (note != null) Text(note, style = Yozma.Body)
        if (account.updateRequired) Text(t("notice.update"), style = Yozma.Body)
    }
}

/** Words used this period, on the home photo, with a bar when the plan has a limit. */
@Composable
private fun UsageBanner(account: AccountInfo?) {
    if (account == null) {
        Banner(R.drawable.art_banner_home, t("stats.ready"), t("stats.readyBody"))
        return
    }
    val limit = account.limitWords
    val of = limit?.let { t("stats.ofLimit", spaced(it.toLong())) } ?: t("stats.unlimited")
    val used = t(if (account.period == "week") "stats.usedWeek" else "stats.usedPlan", of)
    Banner(R.drawable.art_banner_home, t("stats.words", spaced(account.usedWords.toLong())), used) {
        if (limit != null && limit > 0uL) {
            Spacer(Modifier.height(14.dp))
            Meter(
                account.usedWords.toFloat() / limit.toFloat(),
                track = Yozma.Paper.copy(alpha = 0.25f),
                fill = Yozma.Cream,
            )
        }
        Spacer(Modifier.height(10.dp))
        Text(
            t("settings.plan", planName(account.plan)),
            style = Yozma.Small.copy(color = Yozma.Cream),
            modifier = Modifier
                .clip(RoundedCornerShape(50))
                .background(Yozma.Paper.copy(alpha = 0.14f))
                .padding(horizontal = 10.dp, vertical = 4.dp),
        )
    }
}

@Composable
private fun Tile(value: String, label: String, modifier: Modifier) {
    CardBox(modifier, padding = 14.dp) {
        Text(value, style = Yozma.Subheading.copy(color = Yozma.Green))
        Spacer(Modifier.height(2.dp))
        Text(label, style = Yozma.Small, maxLines = 2, overflow = TextOverflow.Ellipsis)
    }
}

@Composable
private fun Dots(count: Int, current: Int) {
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.Center) {
        repeat(count) { index ->
            Box(
                Modifier
                    .padding(horizontal = 3.dp)
                    .size(if (index == current) 18.dp else 7.dp, 7.dp)
                    .clip(CircleShape)
                    .background(if (index == current) Yozma.Green else Yozma.LineStrong),
            )
        }
    }
}

@Composable
private fun HistoryRow(item: HistoryItem, actions: Actions, onReport: () -> Unit) {
    CardBox(Modifier.padding(bottom = 10.dp), padding = 16.dp) {
        val text = item.text
        Text(text ?: t("history.notKept"), style = if (text == null) Yozma.Small else Yozma.Body)
        Spacer(Modifier.height(10.dp))
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(t("history.meta", timeOfDay(item.startedAtMs.toLong()), item.wordCount), style = Yozma.Small.copy(color = Yozma.Faint), modifier = Modifier.weight(1f))
            if (text != null) {
                SmallAction(t("history.copy")) { actions.copy(text) }
                SmallAction(t("history.report")) { onReport() }
                SmallAction(t("common.delete")) { actions.deleteHistoryItem(item.id) }
            }
        }
    }
}

/** A quiet text button for actions on a card. */
@Composable
fun SmallAction(label: String, onClick: () -> Unit) {
    Text(
        label,
        style = Yozma.Small.copy(color = Yozma.Green, fontSize = 13.sp),
        modifier = Modifier.clip(RoundedCornerShape(8.dp)).clickable(onClick = onClick).padding(horizontal = 8.dp, vertical = 6.dp),
    )
}

@Composable
fun Chip(label: String, onClick: () -> Unit) {
    Text(
        label,
        style = Yozma.Small.copy(color = Yozma.Ink),
        modifier = Modifier
            .clip(RoundedCornerShape(50))
            .border(1.dp, Yozma.Line, RoundedCornerShape(50))
            .background(Yozma.Paper)
            .clickable(onClick = onClick)
            .padding(horizontal = 14.dp, vertical = 8.dp),
    )
}

private val MONTHS = listOf("yanvar", "fevral", "mart", "aprel", "may", "iyun", "iyul", "avgust", "sentabr", "oktabr", "noyabr", "dekabr")

fun dayLabel(ms: Long): String {
    val day = Calendar.getInstance().apply { timeInMillis = ms }
    val today = Calendar.getInstance()
    val yesterday = Calendar.getInstance().apply { add(Calendar.DAY_OF_YEAR, -1) }
    fun same(a: Calendar, b: Calendar) = a.get(Calendar.YEAR) == b.get(Calendar.YEAR) && a.get(Calendar.DAY_OF_YEAR) == b.get(Calendar.DAY_OF_YEAR)
    return when {
        same(day, today) -> "Bugun"
        same(day, yesterday) -> "Kecha"
        else -> "${day.get(Calendar.DAY_OF_MONTH)}-${MONTHS[day.get(Calendar.MONTH)]}, ${day.get(Calendar.YEAR)}"
    }
}

fun timeOfDay(ms: Long): String {
    val time = Calendar.getInstance().apply { timeInMillis = ms }
    return "%02d:%02d".format(time.get(Calendar.HOUR_OF_DAY), time.get(Calendar.MINUTE))
}

/** Something to fix first: a clay wash when the button cannot work without it, paper otherwise. */
@Composable
private fun ProblemCard(card: Card) {
    CardBox(color = if (card.blocking) Yozma.Notice else Yozma.Paper, padding = 20.dp) {
        Text(card.title, style = Yozma.Subheading)
        Spacer(Modifier.height(6.dp))
        Text(card.body, style = Yozma.Body.copy(color = Yozma.Muted, fontSize = 15.sp, lineHeight = 22.sp))
        card.action?.let {
            Spacer(Modifier.height(16.dp))
            PrimaryButton(it, onClick = card.onAction)
        }
    }
}
