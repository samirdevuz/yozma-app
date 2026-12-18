package app.yozma.ui

import android.content.Context
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.yozma.core.convertScript
import java.util.Calendar
import java.util.Locale

/** The interface languages, with the codes the core and the backend use. */
enum class Lang(val code: String, val selfName: String) {
    UZ_LATN("uz-Latn", "Özbekça"),
    UZ_CYRL("uz-Cyrl", "Ўзбекча"),
    RU("ru", "Русский"),
    EN("en", "English"),
}

/**
 * Every text the app shows, in four languages. Uzbek Cyrillic is not written by hand: it comes
 * from the Latin through the core's own transliteration, the one dictation uses, so the two can
 * never drift apart. Names stay in Latin letters as on the desktop ("Yozma'ни"), and `[[...]]`
 * keeps any other piece as it is.
 */
object I18n {
    var lang by mutableStateOf(Lang.UZ_LATN)
        private set

    private const val PREFS = "app"
    private const val KEY = "ui_locale"

    /** Names that stay in Latin letters inside Cyrillic text. */
    private val NAMES = listOf("Yozma", "Google", "Telegram", "WhatsApp", "Chrome", "Android", "Accessibility", "Xiaomi", "Samsung", "Payme")
    /** A name with what is glued to it, with or without the apostrophe: "Yozmaga", "Android'ning". */
    private val PROTECTED = Regex("\\[\\[(.+?)]]|\\b(${NAMES.joinToString("|")})['ʼ’]?(\\p{L}*)")

    private var cyrillic: HashMap<String, String>? = null

    /** The saved choice, or the phone's own language the first time. */
    fun init(context: Context) {
        val saved = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString(KEY, null)
        lang = Lang.entries.firstOrNull { it.code == saved } ?: fromSystem()
    }

    fun choose(context: Context, next: Lang) {
        lang = next
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString(KEY, next.code).apply()
        syncCore(context)
    }

    /** The button's messages come from the core, so it has to speak the same language. */
    fun syncCore(context: Context) {
        val code = lang.code
        app.yozma.Core.run(context, { it.setLocale(code) }) {}
    }

    private fun fromSystem(): Lang {
        val system = Locale.getDefault()
        return when (system.language) {
            "ru" -> Lang.RU
            "en" -> Lang.EN
            "uz" -> if (system.script == "Cyrl") Lang.UZ_CYRL else Lang.UZ_LATN
            else -> Lang.UZ_LATN
        }
    }

    /** The text for `key` in the current language, with `{0}`, `{1}` filled from `args`. */
    fun t(key: String, vararg args: Any): String {
        val row = TEXTS[key] ?: return key
        var text = when (lang) {
            Lang.UZ_LATN -> plain(row[0])
            // A fourth text is Cyrillic written by hand, for the rare word the rules get wrong.
            Lang.UZ_CYRL -> if (row.size > 3) row[3] else cyrillicOf(key, row[0])
            Lang.RU -> row[1]
            Lang.EN -> row[2]
        }
        args.forEachIndexed { index, value -> text = text.replace("{$index}", value.toString()) }
        return text
    }

    private fun plain(latin: String) = latin.replace("[[", "").replace("]]", "")

    private fun cyrillicOf(key: String, latin: String): String {
        val table = cyrillic ?: HashMap<String, String>().also { cyrillic = it }
        return table.getOrPut(key) { toCyrillic(latin) }
    }

    private fun toCyrillic(latin: String): String {
        val out = StringBuilder()
        var last = 0
        for (match in PROTECTED.findAll(latin)) {
            out.append(convertScript(latin.substring(last, match.range.first), true))
            val kept = match.groupValues[1]
            if (kept.isNotEmpty()) {
                out.append(kept)
            } else {
                // "Yozmaga" becomes "Yozma'га", the way the desktop writes it.
                out.append(match.groupValues[2])
                val suffix = match.groupValues[3]
                if (suffix.isNotEmpty()) out.append('\'').append(convertScript(suffix, true))
            }
            last = match.range.last + 1
        }
        out.append(convertScript(latin.substring(last), true))
        return out.toString()
    }

    private val MONTHS_UZ = listOf("yanvar", "fevral", "mart", "aprel", "may", "iyun", "iyul", "avgust", "sentabr", "oktabr", "noyabr", "dekabr")
    private val MONTHS_RU = listOf("января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря")
    private val MONTHS_EN = listOf("January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December")

    /** "Bugun", "Kecha", or the date in the way each language writes it. */
    fun day(ms: Long): String {
        val day = Calendar.getInstance().apply { timeInMillis = ms }
        val today = Calendar.getInstance()
        val yesterday = Calendar.getInstance().apply { add(Calendar.DAY_OF_YEAR, -1) }
        fun same(a: Calendar, b: Calendar) = a.get(Calendar.YEAR) == b.get(Calendar.YEAR) && a.get(Calendar.DAY_OF_YEAR) == b.get(Calendar.DAY_OF_YEAR)
        if (same(day, today)) return t("day.today")
        if (same(day, yesterday)) return t("day.yesterday")
        val d = day.get(Calendar.DAY_OF_MONTH)
        val m = day.get(Calendar.MONTH)
        val y = day.get(Calendar.YEAR)
        return when (lang) {
            Lang.UZ_LATN -> "$d-${MONTHS_UZ[m]}, $y"
            Lang.UZ_CYRL -> convertScript("$d-${MONTHS_UZ[m]}, $y", true)
            Lang.RU -> "$d ${MONTHS_RU[m]} $y"
            Lang.EN -> "${MONTHS_EN[m]} $d, $y"
        }
    }
}

fun t(key: String, vararg args: Any) = I18n.t(key, *args)

/** Uzbek Latin (the source of Uzbek Cyrillic), Russian, English, and now and then Uzbek Cyrillic by hand. */
private val TEXTS: Map<String, Array<String>> = mapOf(
    // Common
    "common.continue" to arrayOf("Davom etiş", "Продолжить", "Continue"),
    "common.toSettings" to arrayOf("Sozlamalarga ötiş", "Перейти в настройки", "Go to settings"),
    "common.notNow" to arrayOf("Hozir emas", "Не сейчас", "Not now"),
    "common.allow" to arrayOf("Ruxsat beriş", "Разрешить", "Allow"),
    "common.skip" to arrayOf("Ötkazib yuboriş", "Пропустить", "Skip"),
    "common.cancel" to arrayOf("Bekor", "Отмена", "Cancel"),
    "common.save" to arrayOf("Saqlaş", "Сохранить", "Save"),
    "common.delete" to arrayOf("Öçiriş", "Удалить", "Delete"),
    "common.back" to arrayOf("← Orqaga", "← Назад", "← Back"),
    "common.turnOn" to arrayOf("Yoqiş", "Включить", "Turn on"),
    "link.terms" to arrayOf("Foydalaniş şartlari", "Условия использования", "Terms of use"),
    "link.privacy" to arrayOf("Maxfiylik siyosati", "Политика конфиденциальности", "Privacy policy"),
    "day.today" to arrayOf("Bugun", "Сегодня", "Today"),
    "day.yesterday" to arrayOf("Keça", "Вчера", "Yesterday"),

    // Onboarding
    "welcome.title1" to arrayOf("Ovozdan matn, ", "Голос в текст, ", "Voice to text, "),
    "welcome.title2" to arrayOf("istalgan", "в любом", "in any"),
    "welcome.title3" to arrayOf(" ilovada", " приложении", " app"),
    "welcome.body" to arrayOf("Istalgan ilovada gapiring, matn özi yoziladi.", "Говорите в любом приложении, текст напишется сам.", "Speak in any app and the text writes itself."),
    "signin.title" to arrayOf("Kiriş", "Вход", "Sign in"),
    "signin.body" to arrayOf("Bitta akkaunt: kompyuter va telefon uçun.", "Один аккаунт для компьютера и телефона.", "One account for your computer and phone."),
    "signin.google" to arrayOf("Google bilan davom etiş", "Продолжить с Google", "Continue with Google"),
    "signin.telegram" to arrayOf("Telegram bilan davom etiş", "Продолжить с Telegram", "Continue with Telegram"),
    "signin.agree" to arrayOf("Davom etib, siz ularga rozilik bildirasiz.", "Продолжая, вы соглашаетесь с ними.", "By continuing, you agree to them."),
    "signin.failedStart" to arrayOf(
        "Kiriş boşlanmadi. Internetni tekşirib, qayta urinib köring.",
        "Не удалось начать вход. Проверьте интернет и попробуйте снова.",
        "Couldn't start signing in. Check the internet and try again.",
    ),
    "signin.progress" to arrayOf("Kirilmoqda...", "Входим...", "Signing in..."),
    "signin.cancelled" to arrayOf("Kiriş bekor qilindi.", "Вход отменён.", "Sign-in was cancelled."),
    "signin.offline" to arrayOf("Internet yöq. Qayta urinib köring.", "Нет интернета. Попробуйте снова.", "No internet. Try again."),
    "signin.failed" to arrayOf("Kirib bölmadi. Qayta urinib köring.", "Не удалось войти. Попробуйте снова.", "Couldn't sign in. Try again."),
    "lang.uz" to arrayOf("Özbekça", "Узбекский", "Uzbek"),
    "lang.ru" to arrayOf("Rusça", "Русский", "Russian"),
    "lang.script" to arrayOf("Yozuv", "Алфавит", "Alphabet"),
    "lang.latin" to arrayOf("Lotin", "Латиница", "Latin"),
    "lang.cyrillic" to arrayOf("[[Кирилл]]", "Кириллица", "Cyrillic"),
    "lang.apostrophe" to arrayOf("[[Oʻ]] va [[gʻ]] qanday yozilsin?", "Как писать oʻ и gʻ?", "How to write oʻ and gʻ?"),
    "lang.official" to arrayOf("[[oʻ gʻ]] (rasmiy)", "oʻ gʻ (официально)", "oʻ gʻ (official)"),
    "lang.ascii" to arrayOf("[[o' g']]", "o' g'", "o' g'"),
    "mic.title" to arrayOf("Yozma sizni eşitişi kerak", "Yozma нужно вас слышать", "Yozma needs to hear you"),
    "mic.body" to arrayOf("Faqat tugmani bosganingizda tinglaydi.", "Слушает, только когда вы нажмёте кнопку.", "It listens only when you tap the button."),
    "mic.action" to arrayOf("Mikrofonga ruxsat beriş", "Разрешить микрофон", "Allow the microphone"),
    "overlay.title" to arrayOf("Yozma tugmasini ekranda körsating", "Покажите кнопку Yozma на экране", "Show the Yozma button on screen"),
    "overlay.body" to arrayOf("Matn maydoni yonida kiçik yaşil tugma çiqadi.", "Рядом с полем ввода появится маленькая зелёная кнопка.", "A small green button appears next to text fields."),
    "a11y.title" to arrayOf("Maxsus imkoniyatlar ruxsati", "Разрешение специальных возможностей", "Accessibility permission"),
    "a11y.whyTitle" to arrayOf("Nima uçun kerak", "Зачем это нужно", "Why it is needed"),
    "a11y.why" to arrayOf(
        "Yozma aytganingizni kursor turgan maydonga yozişi uçun Androidʼning maxsus imkoniyatlar (Accessibility) xizmatidan foydalanadi.",
        "Чтобы вставить сказанное в поле, где стоит курсор, Yozma использует службу специальных возможностей Android (Accessibility).",
        "To type what you say into the field where the cursor is, Yozma uses Android's Accessibility service.",
    ),
    "a11y.seesTitle" to arrayOf("Nimani köradi", "Что она видит", "What it sees"),
    "a11y.sees" to arrayOf(
        "Faqat hozir faol bölgan matn maydonini va qaysi ilovada turganingizni. Bu tugmani kerakli paytda körsatiş va matnni töğri joyga yoziş uçun kerak. Ekrandagi boşqa narsalarni öqimaydi va heç qayerga yubormaydi.",
        "Только активное сейчас поле ввода и то, в каком вы приложении. Это нужно, чтобы показывать кнопку в нужный момент и вставлять текст в нужное место. Остальное на экране не читает и никуда не отправляет.",
        "Only the text field that is active right now, and which app you are in. That is what it takes to show the button at the right moment and put the text in the right place. It reads nothing else on the screen and sends nothing anywhere.",
    ),
    "a11y.whereTitle" to arrayOf("Qayerda işlamaydi", "Где не работает", "Where it stays out"),
    "a11y.where" to arrayOf(
        "Parol maydonlarida tugma çiqmaydi va heç narsa yozilmaydi.",
        "В полях для паролей кнопка не появляется и ничего не вставляется.",
        "In password fields the button does not appear and nothing is typed.",
    ),
    "a11y.privacyTitle" to arrayOf("Maxfiylik", "Конфиденциальность", "Privacy"),
    "a11y.privacy" to arrayOf(
        "Ovoz faqat matnga aylantiriş uçun yuboriladi, Yozma uni saqlamaydi. Diktovkalaringiz tarixi faqat şu telefonda, şifrlangan holda turadi.",
        "Голос отправляется только для превращения в текст, Yozma его не хранит. История диктовок хранится только на этом телефоне, в зашифрованном виде.",
        "Your voice is sent only to be turned into text; Yozma does not keep it. Your dictation history stays on this phone only, encrypted.",
    ),
    "a11y.agree" to arrayOf("Roziman", "Согласен", "I agree"),
    "guide.title" to arrayOf("Yozmaga matn yozişga ruxsat bering", "Разрешите Yozma вставлять текст", "Let Yozma type for you"),
    "guide.restrictedTitle" to arrayOf("Avval: Yozma kulrang bölsa", "Сначала: если Yozma серая", "First: if Yozma is greyed out"),
    "guide.restricted" to arrayOf("Ilova haqida → ⋮ → «Çeklangan sozlamalarga ruxsat beriş».", "О приложении → ⋮ → «Разрешить ограниченные настройки».", "App info → ⋮ → \"Allow restricted settings\"."),
    "guide.openDetails" to arrayOf("«Ilova haqida» ni oçiş", "Открыть «О приложении»", "Open App info"),
    "guide.step1" to arrayOf("«Yuklab olingan ilovalar» ni oçing.", "Откройте «Скачанные приложения».", "Open \"Downloaded apps\"."),
    "guide.step2" to arrayOf("Yozmani oçing va tugmani yoqing.", "Откройте Yozma и включите переключатель.", "Open Yozma and turn the switch on."),
    "guide.step3" to arrayOf("«Yozma tezkor tugmasi» (yorliq) ni yoqmang.", "«Быстрая кнопка Yozma» (ярлык) не включайте.", "Leave the \"Yozma shortcut\" off."),
    "guide.step4" to arrayOf("OK ni bosing va şu yerga qayting.", "Нажмите OK и вернитесь сюда.", "Tap OK and come back here."),
    "guide.shortcut" to arrayOf("Yozma tezkor tugmasi", "Быстрая кнопка Yozma", "Yozma shortcut"),
    "guide.open" to arrayOf("Sozlamalarni oçiş", "Открыть настройки", "Open settings"),
    "battery.title" to arrayOf("Yozma doim tayyor tursin", "Пусть Yozma всегда будет готов", "Keep Yozma ready"),
    "battery.body" to arrayOf("Şunda Android tugmani öçirib qöymaydi.", "Тогда Android не будет отключать кнопку.", "So Android never switches the button off."),
    "brand.xiaomi" to arrayOf(
        "Xiaomiʼda yana: Ilova haqida → Avtomatik işga tuşiriş ni yoqing, Batareya tejaş → Çeklovsiz ni tanlang.",
        "На Xiaomi ещё: О приложении → включите Автозапуск, Экономия батареи → Нет ограничений.",
        "On Xiaomi also: App info → turn on Autostart, Battery saver → No restrictions.",
    ),
    "brand.samsung" to arrayOf(
        "Samsungʼda yana: Sozlamalar → Batareya → Fondagi foydalaniş çeklovlari → Heç qaçon uxlamaydigan ilovalar ga Yozmani qöşing.",
        "На Samsung ещё: Настройки → Батарея → Ограничения фонового использования → добавьте Yozma в «Приложения без спящего режима».",
        "On Samsung also: Settings → Battery → Background usage limits → add Yozma to \"Never sleeping apps\".",
    ),
    "brand.transsion" to arrayOf(
        "Bu telefonda yana: Telefon menejeri → Ilovalarni boşqariş → Yozma uçun avtomatik işga tuşirişni yoqing.",
        "На этом телефоне ещё: Диспетчер телефона → Управление приложениями → включите автозапуск для Yozma.",
        "On this phone also: Phone Master → App management → turn on autostart for Yozma.",
    ),
    "brand.honor" to arrayOf(
        "Bu telefonda yana: Batareya → Ilovalarni işga tuşiriş → Yozma → Qölda boşqariş, uçala tugmani yoqing.",
        "На этом телефоне ещё: Батарея → Запуск приложений → Yozma → Управлять вручную, включите все три переключателя.",
        "On this phone also: Battery → App launch → Yozma → Manage manually, turn on all three switches.",
    ),
    "try.title" to arrayOf("Sinab köring", "Попробуйте", "Try it"),
    "try.body" to arrayOf("Maydonga bosing, yaşil tugmani bosing va gapiring.", "Нажмите на поле, затем на зелёную кнопку и говорите.", "Tap the field, tap the green button and speak."),
    "try.hint" to arrayOf("Şu yerga bosing", "Нажмите сюда", "Tap here"),
    "try.later" to arrayOf("Keyinroq", "Позже", "Later"),
    "try.done" to arrayOf("Tayyor", "Готово", "Done"),

    // Home
    "tab.home" to arrayOf("Boş sahifa", "Главная", "Home"),
    "tab.dictionary" to arrayOf("Luğat", "Словарь", "Dictionary"),
    "tab.snippets" to arrayOf("Snippetlar", "Сниппеты", "Snippets"),
    "tab.notes" to arrayOf("Eslatmalar", "Заметки", "Notes"),
    "sync.section" to arrayOf("Qurilmalar orasida", "Между устройствами", "Across devices"),
    "sync.title" to arrayOf("Tarixni boşqa qurilmalarda ham köriş", "Видеть историю на других устройствах", "See your history on your other devices"),
    "sync.hint" to arrayOf("Tarix telefonda şifrlanib, keyin yuboriladi. Uni faqat sizning qurilmalaringiz oça oladi, server ham öqiy olmaydi.", "История шифруется на телефоне и только потом отправляется. Открыть её могут только ваши устройства, сервер прочитать не может.", "The history is encrypted on the phone before it leaves. Only your devices can open it; the server can't read it."),
    "sync.locked" to arrayOf("Tarixni qurilmalar orasida sinxronlaş [[Plus]] va [[Pro]] tariflarida bor.", "Синхронизация истории доступна в тарифах Plus и Pro.", "Syncing the history across devices comes with Plus and Pro."),
    "sync.waitingTitle" to arrayOf("Bu telefon tasdiqni kutyapti", "Этот телефон ждёт подтверждения", "This phone is waiting to be approved"),
    "sync.waitingHint" to arrayOf("Kalit bor qurilmada Yozma sozlamalarini oçing va şu raqamlarni kiriting.", "Откройте настройки Yozma на устройстве с ключом и введите эти цифры.", "On a device that has the key, open Yozma's settings and enter these digits."),
    "sync.recoverTitle" to arrayOf("Tiklaş kodi bilan oçiş", "Открыть кодом восстановления", "Open with the recovery code"),
    "sync.recoverHint" to arrayOf("Kalit bor qurilma qolmagan bölsa, sinxronni yoqqanda bir marta körsatilgan kodni kiriting.", "Если устройств с ключом не осталось, введите код, показанный один раз при включении синхронизации.", "If no device with the key is left, enter the code that was shown once when you turned the sync on."),
    "sync.recover" to arrayOf("Oçiş", "Открыть", "Open"),
    "sync.startOverTitle" to arrayOf("Hammasini noldan boşlaş", "Начать всё заново", "Start everything over"),
    "sync.startOverHint" to arrayOf("Kalit bor qurilma ham, tiklaş kodi ham qolmagan bölsa. Serverdagi sinxronlangan tarix öçadi, har bir qurilmadagi tarix qoladi.", "Если не осталось ни устройства с ключом, ни кода восстановления. Синхронизированная история на сервере удалится, история на каждом устройстве останется.", "Only if no device with the key and no recovery code are left. The synced history on the server is deleted; the history on each device stays."),
    "sync.startOver" to arrayOf("Noldan boşlaş", "Начать заново", "Start over"),
    "sync.startOverConfirm" to arrayOf("Ha, noldan boşlaş", "Да, начать заново", "Yes, start over"),
    "sync.items" to arrayOf("{0} ta yozuv sinxronlangan", "Синхронизировано записей: {0}", "{0} items synced"),
    "sync.limit" to arrayOf("Tarifingizda {0} tagaça", "В вашем тарифе до {0}", "Up to {0} on your plan"),
    "sync.approveTitle" to arrayOf("{0} qurilmasi tasdiqni kutyapti", "Устройство {0} ждёт подтверждения", "A {0} device is waiting to be approved"),
    "sync.approveHint" to arrayOf("Şu qurilmada körinayotgan olti raqamni kiriting. Raqamlar mos kelmasa, tasdiqlamang.", "Введите шесть цифр, которые видны на том устройстве. Если цифры не совпадают, не подтверждайте.", "Enter the six digits that device shows. If they don't match, don't approve it."),
    "sync.approve" to arrayOf("Tasdiqlaş", "Подтвердить", "Approve"),
    "sync.codeTitle" to arrayOf("Tiklaş kodi", "Код восстановления", "Recovery code"),
    "sync.codeHint" to arrayOf("Barça qurilma yöqolsa, tarixni şu kod oçadi. Yangisini olsangiz, eskisi işlamay qoladi.", "Если пропадут все устройства, историю откроет этот код. Новый код отменяет старый.", "If every device is lost, this code opens the history. Getting a new one stops the old one."),
    "sync.codeMissing" to arrayOf("Tiklaş kodi hali yöq. Yangisini olib, xavfsiz joyga yozib qöying.", "Кода восстановления пока нет. Получите новый и запишите в надёжное место.", "There's no recovery code yet. Get one and write it down somewhere safe."),
    "sync.newCode" to arrayOf("Yangi kod oliş", "Новый код", "Get a new code"),
    "sync.recoveryTitle" to arrayOf("Tiklaş kodini yozib oling", "Запишите код восстановления", "Write down your recovery code"),
    "sync.recoveryBody" to arrayOf("Barça qurilmangiz yöqolsa, tarixni faqat şu kod oçadi. U boşqa körsatilmaydi: na bu telefon, na server uni saqlamaydi.", "Если пропадут все ваши устройства, историю откроет только этот код. Больше он не покажется: его не хранит ни этот телефон, ни сервер.", "If all your devices are lost, only this code opens the history. It won't be shown again: neither this phone nor the server keeps it."),
    "sync.recoverySaved" to arrayOf("Yozib oldim", "Я записал", "I wrote it down"),
    "sync.err.wrongCode" to arrayOf("Kod mos kelmadi. Qaytadan tekşirib köring.", "Код не подошёл. Проверьте и попробуйте снова.", "That code didn't match. Check it and try again."),
    "sync.err.offline" to arrayOf("Internet yöq. Ulanib, qayta urinib köring.", "Нет интернета. Подключитесь и попробуйте снова.", "No internet. Connect and try again."),
    "sync.err.signedOut" to arrayOf("Avval hisobingizga kiring.", "Сначала войдите в аккаунт.", "Sign in first."),
    "sync.err.full" to arrayOf("Sinxronlangan tarix tarifingiz ruxsat bergan hajmga yetdi. Yangi yozuvlar şu telefonda qoladi.", "Синхронизированная история достигла объёма, который позволяет тариф. Новые записи останутся на этом телефоне.", "The synced history is as big as your plan allows. New items stay on this phone."),
    "sync.err.failed" to arrayOf("Bajarib bölmadi. Birozdan keyin qayta urinib köring.", "Не получилось. Попробуйте чуть позже.", "That didn't work. Try again in a little while."),
    "settings.clearSynced" to arrayOf("Sinxron yoqilgan: tarix boşqa qurilmalaringizdan ham öçadi.", "Синхронизация включена: история удалится и с других ваших устройств.", "Sync is on: the history is deleted from your other devices too."),
    "tab.files" to arrayOf("Fayllar", "Файлы", "Files"),
    "files.intro" to arrayOf("Audio fayl yoki ovozli xabarni matnga aylantiring.", "Превратите аудиофайл или голосовое сообщение в текст.", "Turn an audio file or voice message into text."),
    "files.how" to arrayOf("Fayl tanlang yoki boşqa ilovadan ovozli xabarni Yozmaga ulaşing.", "Выберите файл или поделитесь голосовым сообщением из другого приложения с Yozma.", "Choose a file, or share a voice message to Yozma from another app."),
    "files.kinds" to arrayOf("Telegram ovozli xabarlari, [[mp3, m4a, ogg, wav, flac]] va boşqalar.", "Голосовые из Telegram, mp3, m4a, ogg, wav, flac и другие.", "Telegram voice messages, mp3, m4a, ogg, wav, flac and more."),
    "files.pick" to arrayOf("Fayl tanlaş", "Выбрать файл", "Choose a file"),
    "files.left" to arrayOf("Bu oy {0} daqiqa qoldi", "В этом месяце осталось {0} мин", "{0} min left this month"),
    "files.locked" to arrayOf("Fayllarni matnga aylantiriş [[Plus]] va [[Pro]] tariflarida bor.", "Файлы в текст доступны в тарифах Plus и Pro.", "Files to text come with Plus and Pro."),
    "files.reading" to arrayOf("Fayl öqilyapti: {0}", "Читаю файл: {0}", "Reading the file: {0}"),
    "files.sending" to arrayOf("Matnga aylantirilyapti: {0}/{1}", "Превращаю в текст: {0} из {1}", "Turning into text: part {0} of {1}"),
    "files.cancel" to arrayOf("Töxtatiş", "Остановить", "Stop"),
    "files.copy" to arrayOf("Nusxalaş", "Копировать", "Copy"),
    "files.copied" to arrayOf("Nusxalandi", "Скопировано", "Copied"),
    "files.share" to arrayOf("Ulaşiş", "Поделиться", "Share"),
    "files.another" to arrayOf("Boşqa fayl", "Другой файл", "Another file"),
    "files.partial" to arrayOf("Töxtagunça çiqqan matn:", "Текст до остановки:", "Text so far:"),
    "files.err.unsupported" to arrayOf("Bu fayl turini öqib bölmadi. [[mp3, m4a, ogg]] yoki [[wav]] faylini sinab köring.", "Этот тип файла не читается. Попробуйте mp3, m4a, ogg или wav.", "This kind of file can't be read. Try mp3, m4a, ogg or wav."),
    "files.err.broken" to arrayOf("Faylni öqib bölmadi: u buzilgan bölişi mumkin.", "Не удалось прочитать файл: возможно, он повреждён.", "The file couldn't be read. It may be damaged."),
    "files.err.empty" to arrayOf("Faylda ovoz topilmadi.", "В файле нет звука.", "No sound was found in the file."),
    "files.err.tooLong" to arrayOf("Fayl {0} daqiqa, bu oy esa {1} daqiqa qolgan.", "Файл длится {0} мин, а в этом месяце осталось {1} мин.", "The file is {0} min, and {1} min are left this month."),
    "files.err.quota" to arrayOf("Bu oylik fayl daqiqalari tugadi.", "Минуты для файлов в этом месяце закончились.", "This month's file minutes are used up."),
    "files.err.offline" to arrayOf("Internet yöq. Ulanib, qayta urinib köring.", "Нет интернета. Подключитесь и попробуйте снова.", "No internet. Connect and try again."),
    "files.err.signedOut" to arrayOf("Avval hisobingizga kiring.", "Сначала войдите в аккаунт.", "Sign in first."),
    "files.err.busy" to arrayOf("Boşqa fayl hali matnga aylantirilyapti.", "Другой файл ещё превращается в текст.", "Another file is still being turned into text."),
    "files.err.failed" to arrayOf("Matnga aylantirib bölmadi. Birozdan keyin qayta urinib köring.", "Не получилось. Попробуйте чуть позже.", "That didn't work. Try again in a little while."),
    "card.signin.body" to arrayOf("Diktovka akkaunt bilan işlaydi.", "Диктовка работает с аккаунтом.", "Dictation needs an account."),
    "card.signin.title" to arrayOf("Kiriş kerak", "Нужно войти", "Sign in needed"),
    "card.mic.title" to arrayOf("Sizni eşitmayapmiz", "Мы вас не слышим", "We can't hear you"),
    "card.mic.body" to arrayOf("Yozma işlaşi uçun mikrofonga ruxsat bering.", "Разрешите микрофон, чтобы Yozma работал.", "Allow the microphone so Yozma can work."),
    "card.overlay.title" to arrayOf("Yozma tugmasini yoqing", "Включите кнопку Yozma", "Turn on the Yozma button"),
    "card.overlay.body" to arrayOf(
        "Istalgan ilovada işlaşi uçun «Boşqa ilovalar ustida körsatiş» ga ruxsat bering.",
        "Чтобы она работала в любом приложении, разрешите «Поверх других приложений».",
        "To work in any app, allow \"Display over other apps\".",
    ),
    "card.a11y.title" to arrayOf("Yozma matn yoza olmayapti", "Yozma не может вставлять текст", "Yozma can't type"),
    "card.a11y.body" to arrayOf(
        "Sozlamalarda Yozma uçun maxsus imkoniyatlarni yoqing.",
        "Включите для Yozma специальные возможности в настройках.",
        "Turn on Accessibility for Yozma in Settings.",
    ),
    "card.a11y.action" to arrayOf("Körsatib beriş", "Показать как", "Show me how"),
    "card.bubble.title" to arrayOf("Yozma tugmasi öçiq", "Кнопка Yozma выключена", "The Yozma button is off"),
    "card.bubble.body" to arrayOf(
        "Yoqsangiz, matn maydonlari yonida yaşil tugma çiqadi.",
        "Если включить, рядом с полями ввода появится зелёная кнопка.",
        "Turn it on and a green button appears next to text fields.",
    ),
    "card.battery.body" to arrayOf(
        "Android fondagi ilovalarni töxtatib qöyadi. Ruxsat bersangiz, tugma har doim joyida böladi.",
        "Android останавливает фоновые приложения. С разрешением кнопка всегда будет на месте.",
        "Android stops background apps. With your permission the button is always there.",
    ),
    "card.notify.title" to arrayOf("Bildirişnomalar", "Уведомления", "Notifications"),
    "card.notify.body" to arrayOf(
        "Yozma işlayotganini bildirişnomada körsatadi.",
        "Yozma показывает в уведомлении, что работает.",
        "Yozma shows in a notification that it is running.",
    ),
    "stats.words" to arrayOf("{0} söz", "{0} слов", "{0} words"),
    "stats.wordsBody" to arrayOf("şu telefonda aytildi", "сказано на этом телефоне", "said on this phone"),
    "stats.pace" to arrayOf("{0} söz/daqiqa", "{0} слов/мин", "{0} words/min"),
    "stats.paceBody" to arrayOf("örtaça gapiriş tezligingiz", "ваша средняя скорость речи", "your average speaking pace"),
    "stats.saved" to arrayOf("{0} daqiqa", "{0} мин", "{0} min"),
    "stats.savedBody" to arrayOf("yoziş örniga gapirib tejaldi", "сэкономлено вместо набора", "saved by speaking instead of typing"),
    "stats.streak" to arrayOf("{0} kun", "{0} дн.", "{0} days"),
    "stats.streakBody" to arrayOf("ketma-ket gapirdingiz", "подряд с диктовкой", "in a row"),
    "stats.usedWeek" to arrayOf("bu hafta işlatildi, {0}", "использовано на этой неделе, {0}", "used this week, {0}"),
    "stats.usedPlan" to arrayOf("şu oy işlatildi, {0}", "использовано в этом месяце, {0}", "used this month, {0}"),
    "stats.ofLimit" to arrayOf("{0} sözdan", "из {0}", "of {0}"),
    "stats.unlimited" to arrayOf("çeklovsiz", "без лимита", "unlimited"),
    "stats.ready" to arrayOf("Yozma tayyor", "Yozma готов", "Yozma is ready"),
    "stats.readyBody" to arrayOf(
        "Istalgan ilovada matn maydoniga bosing va yaşil tugmani bosing.",
        "В любом приложении нажмите на поле ввода, затем на зелёную кнопку.",
        "In any app, tap a text field, then the green button.",
    ),
    "history.neverKept" to arrayOf(
        "Tarix saqlanmaydi: sozlamalarda şunday tanlangan.",
        "История не хранится: так выбрано в настройках.",
        "History is not kept: that is what Settings says.",
    ),
    "history.empty" to arrayOf("Diktovkalaringiz şu yerda körinadi.", "Здесь появятся ваши диктовки.", "Your dictations will show up here."),
    "history.title" to arrayOf("Tarix", "История", "History"),
    "donate.section" to arrayOf("Modelni yaxşilaş", "Улучшение модели", "Improving the model"),
    "settings.donateVoice" to arrayOf("Ovozimni Yozmaʼni yaxşilaşga beriş", "Отдавать мой голос на улучшение Yozma", "Give my voice to improve Yozma"),
    "settings.donateVoiceHint" to arrayOf(
        "Standart holatda öçiq. Yoqsangiz, diktantlaringiz ovozi va matni özbekça nutq modelini yaxşilaş uçun saqlanadi. Öçirsangiz, berilganlari ham öçiriladi.",
        "По умолчанию выключено. Если включить, голос и текст ваших диктовок сохраняются для улучшения узбекской модели речи. Если выключить, отданное тоже удаляется.",
        "Off by default. Turned on, the audio and text of your dictations are kept to improve the Uzbek speech model. Turned off, what you gave is deleted too.",
    ),
    "settings.donateVoiceClosed" to arrayOf("Hozir ovoz yiğilmaydi.", "Сейчас голоса не собираются.", "Voices are not being collected right now."),
    "donate.title" to arrayOf("Ovozingizni berasizmi?", "Отдать ваш голос?", "Give your voice?"),
    "donate.what" to arrayOf(
        "Har bir diktantning ovozi va model eşitgan matn saqlanadi.",
        "Сохраняются голос каждой диктовки и текст, который услышала модель.",
        "The audio of each dictation is kept with the text the model heard.",
    ),
    "donate.why" to arrayOf(
        "Ular faqat Yozmaʼning özbekça nutq modelini örgatiş uçun işlatiladi, sotilmaydi va boşqa maqsadga berilmaydi.",
        "Они используются только для обучения узбекской модели речи Yozma, не продаются и не передаются для других целей.",
        "They are used only to train Yozma’s Uzbek speech model, never sold and never given out for anything else.",
    ),
    "donate.where" to arrayOf(
        "Juda qisqa, jim va juda uzun bölaklar avtomatik taşlanadi. Qayerda va qança saqlanişi maxfiylik sahifasida yozilgan.",
        "Слишком короткие, тихие и слишком длинные куски отбрасываются автоматически. Где и сколько они хранятся, написано на странице конфиденциальности.",
        "Very short, silent and very long pieces are dropped automatically. Where and how long they are kept is on the privacy page.",
    ),
    "donate.phone" to arrayOf(
        "Mobil internetda faqat qisqa diktantlar yuboriladi, uzunlari faqat Wi-Fiʼda. Yuborilmaganlari telefonda saqlanib qolmaydi.",
        "По мобильному интернету отправляются только короткие диктовки, длинные только по Wi-Fi. Неотправленные на телефоне не копятся.",
        "On mobile data only short dictations are sent, longer ones only on Wi-Fi. Nothing unsent piles up on the phone.",
    ),
    "donate.control" to arrayOf(
        "Istalgan vaqt şu yerda öçirasiz. Öçirganingizda berilgan ovozlarning hammasi öçiriladi.",
        "Выключить можно здесь в любой момент. Тогда все отданные голоса удаляются.",
        "Turn it off here at any time. Then every voice you gave is deleted.",
    ),
    "donate.agree" to arrayOf("Roziman", "Согласен", "I agree"),
    "donate.failed" to arrayOf("Saqlanmadi. Internetni tekşirib, qayta urining.", "Не сохранилось. Проверьте интернет и попробуйте снова.", "Not saved. Check the internet and try again."),
    "notice.waitlistTitle" to arrayOf("Siz navbatdasiz", "Вы в очереди", "You're on the waitlist"),
    "notice.waitlist" to arrayOf(
        "Navbatda {0}-örindasiz. Navbatingiz kelganda Yozma şu yerda oçiladi.",
        "Ваше место в очереди: {0}. Когда подойдёт очередь, Yozma откроется здесь.",
        "Your place in line: {0}. When your turn comes, Yozma opens right here.",
    ),
    "notice.update" to arrayOf(
        "Ilovaning yangi versiyasi bor. Işlaşda davom etiş uçun yangilang.",
        "Вышла новая версия приложения. Обновите его, чтобы продолжить работу.",
        "A new version of the app is out. Update it to keep working.",
    ),
    "home.tip" to arrayOf(
        "Istalgan ilovada matn maydoniga bosing, keyin yaşil tugmani bosing va gapiring.",
        "Нажмите на поле ввода в любом приложении, затем на зелёную кнопку и говорите.",
        "Tap a text field in any app, then tap the green button and speak.",
    ),
    "welcome.demoThem" to arrayOf("Ertaga qayerda uçraşamiz?", "Где встретимся завтра?", "Where shall we meet tomorrow?"),
    "welcome.demoYou" to arrayOf(
        "Soat önda, Çorsu yonidagi çoyxonada",
        "В десять, в чайхане у Чорсу",
        "At ten, at the teahouse by Chorsu",
    ),
    "history.notKept" to arrayOf("Matn saqlanmagan", "Текст не сохранён", "Text not kept"),
    "history.meta" to arrayOf("{0} · {1} söz", "{0} · {1} слов", "{0} · {1} words"),
    "history.copy" to arrayOf("Nusxalaş", "Копировать", "Copy"),
    "history.report" to arrayOf("Xato bor", "Есть ошибка", "Something's wrong"),
    "report.title" to arrayOf("Qanday bölişi kerak edi?", "Как должно было быть?", "What should it have said?"),
    "report.hint" to arrayOf("Töğri matn", "Правильный текст", "The right text"),
    "report.send" to arrayOf("Yuboriş", "Отправить", "Send"),
    "report.note" to arrayOf(
        "Matn va töğrisi Yozmaga yuboriladi: tanib olişni yaxşilaş uçun.",
        "Текст и правильный вариант отправятся в Yozma, чтобы улучшить распознавание.",
        "The text and the right version go to Yozma, to improve recognition.",
    ),

    // Dictionary, snippets, notes
    "dict.explain" to arrayOf(
        "Ismlar, brendlar, atamalar: Yozma ularni siz yozgandek yozadi. Masalan, «Payme» ni «peymi» deb eşitsa ham.",
        "Имена, бренды, термины: Yozma пишет их так, как вы их записали. Например, «Payme», даже если услышит «пейми».",
        "Names, brands, terms: Yozma writes them the way you do. For example \"Payme\", even if it hears \"peymi\".",
        // Written by hand: the rules would read "eshitsa" as "ц".
        "Исмлар, брендлар, атамалар: Yozma уларни сиз ёзгандек ёзади. Масалан, «Payme» ни «пейми» деб эшитса ҳам.",
    ),
    "dict.word" to arrayOf("Söz", "Слово", "Word"),
    "dict.heard" to arrayOf(
        "Qanday eşitilişi mumkin (ixtiyoriy, vergul bilan)",
        "Как может послышаться (необязательно, через запятую)",
        "How it might be heard (optional, comma-separated)",
    ),
    "dict.add" to arrayOf("Qöşiş", "Добавить", "Add"),
    "dict.none" to arrayOf("Hali öz sözlaringiz yöq.", "Своих слов пока нет.", "No words of your own yet."),
    "dict.count" to arrayOf("{0} / {1} söz", "{0} / {1} слов", "{0} / {1} words"),
    "dict.full" to arrayOf(
        "Luğat töldi: tarifingizda {0} tagaça öz sözingiz sığadi.",
        "Словарь заполнен: на вашем тарифе до {0} своих слов.",
        "The dictionary is full: your plan holds up to {0} words of your own.",
    ),
    "dict.fullNote" to arrayOf(
        "Tarifingizda luğatga {0} tagaça öz sözingiz sığadi. [[Plus]] va [[Pro]] tariflarida çeklov yöq.",
        "На вашем тарифе в словаре до {0} своих слов. В тарифах Plus и Pro ограничения нет.",
        "Your plan holds up to {0} words of your own. Plus and Pro have no limit.",
    ),
    "snip.explain" to arrayOf(
        "Qisqa söz ayting, Yozma uning örniga töliq matnni yozadi. Masalan, «manzilim» deganda uy manzilingiz.",
        "Скажите короткое слово, и Yozma впишет вместо него полный текст. Например, ваш адрес по слову «адрес».",
        "Say a short word and Yozma types the full text instead. For example, your home address when you say \"my address\".",
    ),
    "snip.new" to arrayOf("Yangi snippet", "Новый сниппет", "New snippet"),
    "snip.none" to arrayOf("Hali snippet yöq.", "Сниппетов пока нет.", "No snippets yet."),
    "snip.title" to arrayOf("Snippet", "Сниппет", "Snippet"),
    "snip.trigger" to arrayOf("Aytiladigan söz", "Слово, которое вы скажете", "The word you say"),
    "snip.body" to arrayOf("Yoziladigan matn", "Текст, который появится", "The text it becomes"),
    "notes.explain" to arrayOf(
        "Özingiz uçun yozuvlar. Eslatma içida ham yaşil tugma işlaydi: gapiring, matn yoziladi.",
        "Записи для себя. Зелёная кнопка работает и в заметке: говорите, и текст появится.",
        "Notes for yourself. The green button works in a note too: speak and the text appears.",
    ),
    "notes.new" to arrayOf("Yangi eslatma", "Новая заметка", "New note"),
    "notes.none" to arrayOf("Hali eslatma yöq.", "Заметок пока нет.", "No notes yet."),
    "notes.empty" to arrayOf("Böş eslatma", "Пустая заметка", "Empty note"),
    "notes.back" to arrayOf("← Saqlaş", "← Сохранить", "← Save"),
    "notes.hint" to arrayOf(
        "Yozing yoki yaşil tugmani bosib gapiring",
        "Пишите или нажмите зелёную кнопку и говорите",
        "Type, or tap the green button and speak",
    ),

    // Settings
    "settings.title" to arrayOf("Sozlamalar", "Настройки", "Settings"),
    "settings.account" to arrayOf("Akkaunt", "Аккаунт", "Account"),
    "settings.plan" to arrayOf("Tarif: {0}", "Тариф: {0}", "Plan: {0}"),
    "settings.plans" to arrayOf("Tariflar", "Тарифы", "Plans"),
    "settings.signOut" to arrayOf("Çiqiş", "Выйти", "Sign out"),
    "settings.deleteAccount" to arrayOf("Akkauntni öçiriş", "Удалить аккаунт", "Delete account"),
    "settings.button" to arrayOf("Tugma", "Кнопка", "Button"),
    "settings.bubble" to arrayOf("Yozma tugmasi", "Кнопка Yozma", "Yozma button"),
    "settings.interface" to arrayOf("Interfeys tili", "Язык интерфейса", "App language"),
    "settings.script" to arrayOf("Yozuv", "Алфавит", "Alphabet"),
    "settings.apostrophe" to arrayOf("[[Oʻ]] va [[gʻ]]", "oʻ и gʻ", "oʻ and gʻ"),
    "settings.style" to arrayOf("Uslub", "Стиль", "Style"),
    "settings.styleHint" to arrayOf(
        "Rasmiy, Erkin va Juda erkin faqat tiniş belgilari va boş harflarni özgartiradi, sözlarni emas. Hamma ilovada bir xil.",
        "Формальный, Свободный и Очень свободный меняют только знаки препинания и заглавные буквы, не слова. Во всех приложениях одинаково.",
        "Formal, Casual and Very casual change only punctuation and capital letters, not the words. The same in every app.",
    ),
    "settings.styleLocked" to arrayOf(
        "Uslub Plus va Pro tariflarida. Free tarifida matn “Rasmiy” körinişda qöyiladi.",
        "Стиль доступен в Plus и Pro. В Free текст вставляется в виде «Формальный».",
        "Style comes with Plus and Pro. On Free the text is inserted as Formal.",
    ),
    "style.formal" to arrayOf("Rasmiy", "Формальный", "Formal"),
    "style.casual" to arrayOf("Erkin", "Свободный", "Casual"),
    "style.veryCasual" to arrayOf("Juda erkin", "Очень свободный", "Very casual"),
    "style.own" to arrayOf("Özimniki", "Свой", "My own"),
    "style.ownBody" to arrayOf(
        "Matn siz yozgan tasvirga qarab qayta yoziladi. Buning uçun internet kerak.",
        "Текст переписывается по вашему описанию. Для этого нужен интернет.",
        "The text is rewritten to match your description. This needs the internet.",
    ),
    "style.ownHint" to arrayOf("Masalan: qisqa, samimiy, ortiqça vergulsiz.", "Например: коротко, дружелюбно, без лишних запятых.", "For example: short, friendly, no extra commas."),
    "style.ownSave" to arrayOf("Saqlaş", "Сохранить", "Save"),
    "style.ownEmpty" to arrayOf(
        "Tasvir yozilmagunça matn “Rasmiy” körinişda qoladi.",
        "Пока описания нет, текст остаётся в виде «Формальный».",
        "Until you write a description, the text stays Formal.",
    ),
    "style.sample" to arrayOf(
        "Salom, ertaga tuşlikka çiqamizmi? Soat 12 da bölsa, menga qulay.",
        "Привет, завтра пойдём на обед? Если в 12, мне удобно.",
        "Hi, shall we have lunch tomorrow? If it is at 12, that suits me.",
    ),
    "settings.privacy" to arrayOf("Maxfiylik", "Конфиденциальность", "Privacy"),
    "settings.retention" to arrayOf("Diktovkalar tarixi qança saqlansin", "Сколько хранить историю диктовок", "How long to keep dictation history"),
    "retention.never" to arrayOf("Saqlanmasin", "Не хранить", "Don't keep"),
    "retention.day" to arrayOf("1 kun", "1 день", "1 day"),
    "retention.month" to arrayOf("30 kun", "30 дней", "30 days"),
    "retention.forever" to arrayOf("Doim", "Всегда", "Always"),
    "settings.local" to arrayOf(
        "Tarix faqat şu telefonda, şifrlangan holda turadi.",
        "История хранится только на этом телефоне, в зашифрованном виде.",
        "History stays on this phone only, encrypted.",
    ),
    "settings.clear" to arrayOf("Tarixni tozalaş", "Очистить историю", "Clear history"),
    "settings.help" to arrayOf("Yordam", "Помощь", "Help"),
    "settings.log" to arrayOf("Jurnal (sinov uçun)", "Журнал (для проверки)", "Log (for testing)"),
    "settings.version" to arrayOf("Versiya {0}", "Версия {0}", "Version {0}"),
    "confirm.clear.title" to arrayOf("Tarix tozalansinmi?", "Очистить историю?", "Clear the history?"),
    "confirm.clear.body" to arrayOf(
        "Şu telefondagi barça diktovkalar matni öçadi. Qaytarib bölmaydi.",
        "Текст всех диктовок на этом телефоне будет удалён. Вернуть нельзя.",
        "The text of every dictation on this phone is deleted. This can't be undone.",
    ),
    "confirm.clear.action" to arrayOf("Tozalaş", "Очистить", "Clear"),
    "confirm.delete.title" to arrayOf("Akkaunt öçirilsinmi?", "Удалить аккаунт?", "Delete the account?"),
    "confirm.delete.body" to arrayOf(
        "Akkauntingiz va tarifingiz serverdan butunlay öçiriladi, şu telefondagi tarix ham. Qaytarib bölmaydi.",
        "Аккаунт и тариф будут полностью удалены с сервера, история на этом телефоне тоже. Вернуть нельзя.",
        "Your account and plan are deleted from the server for good, and the history on this phone too. This can't be undone.",
    ),
    "plan.free" to arrayOf("Bepul", "Бесплатный", "Free"),
    "plan.custom" to arrayOf("Maxsus", "Индивидуальный", "Custom"),

    // Messages after an action
    "toast.copied" to arrayOf("Nusxalandi", "Скопировано", "Copied"),
    "toast.reported" to arrayOf("Rahmat, yuborildi", "Спасибо, отправлено", "Thanks, sent"),
    "toast.cleared" to arrayOf("Tarix tozalandi", "История очищена", "History cleared"),
    "toast.termAdded" to arrayOf("Luğatga qöşildi", "Добавлено в словарь", "Added to the dictionary"),
    "toast.saved" to arrayOf("Saqlandi", "Сохранено", "Saved"),
    "toast.invalid" to arrayOf("Bu qiymat qabul qilinmadi.", "Это значение не принято.", "That value wasn't accepted."),
    "toast.failed" to arrayOf("Saqlab bölmadi.", "Не удалось сохранить.", "Couldn't save."),
    "toast.accountDeleted" to arrayOf("Akkaunt öçirildi", "Аккаунт удалён", "Account deleted"),
    "toast.deleteFailed" to arrayOf(
        "Akkauntni öçirib bölmadi. Internetni tekşiring.",
        "Не удалось удалить аккаунт. Проверьте интернет.",
        "Couldn't delete the account. Check the internet.",
    ),

    // Dictation language, as on the desktop: one choice, the other words come along
    "speech.all" to arrayOf("Özbek, rus va ingliz", "Узбекский, русский и английский", "Uzbek, Russian and English"),
    "lang.en" to arrayOf("Inglizça", "Английский", "English"),
    "guide.autostartTitle" to arrayOf("Avval: Avtomatik işga tuşiriş", "Сначала: автозапуск", "First: Autostart"),
    "guide.autostart" to arrayOf("Xiaomi telefonda Yozma uçun «Avtomatik işga tuşiriş»ni yoqing, aks holda tugma işlamaydi.", "На Xiaomi включите «Автозапуск» для Yozma, иначе кнопка не заработает.", "On Xiaomi phones, turn on \"Autostart\" for Yozma, or the button will not work."),
    "guide.autostartOpen" to arrayOf("Avtomatik işga tuşirişni oçiş", "Открыть автозапуск", "Open Autostart"),
    "stuck.title" to arrayOf("Yozma yoqildi, lekin işlamayapti", "Yozma включён, но не работает", "Yozma is on but not running"),
    "stuck.body" to arrayOf("Avtomatik işga tuşirişni yoqing, keyin maxsus imkoniyatlarda Yozmani öçirib, qayta yoqing.", "Включите автозапуск, затем выключите и снова включите Yozma в спецвозможностях.", "Turn on Autostart, then switch Yozma off and on again in Accessibility."),
    "stuck.continue" to arrayOf("Baribir davom etiş", "Всё равно продолжить", "Continue anyway"),
    "speech.title" to arrayOf("Qaysi tilda gapirasiz?", "На каком языке вы говорите?", "Which language do you speak?"),
    "speech.label" to arrayOf("Diktant tili", "Язык диктовки", "Dictation language"),
    "speech.note" to arrayOf(
        "Gap içidagi rusça va inglizça sözlar ham yoziladi.",
        "Русские и английские слова внутри фразы тоже записываются.",
        "Russian and English words inside a sentence are written too.",
    ),

    // The text-selection menu
    "transform.title" to arrayOf("Yozma bilan tahrirlaş", "Изменить с Yozma", "Edit with Yozma"),
    "transform.script" to arrayOf("Boşqa yozuvga (lotin ↔ kirill)", "Другим алфавитом (латиница ↔ кириллица)", "Other alphabet (Latin ↔ Cyrillic)"),
    "transform.polish" to arrayOf("Silliqlaş", "Сгладить", "Polish"),
    "transform.formal" to arrayOf("Rasmiy özbekça", "Официальный узбекский", "Formal Uzbek"),
    "transform.working" to arrayOf("Tahrirlanmoqda...", "Редактируем...", "Editing..."),
    "transform.failed" to arrayOf(
        "Tahrirlab bölmadi. Internetni tekşirib, qayta urinib köring.",
        "Не удалось изменить. Проверьте интернет и попробуйте снова.",
        "Couldn't edit it. Check the internet and try again.",
    ),
    "transform.copied" to arrayOf(
        "Bu maydonni özgartirib bölmaydi: natija nusxalandi.",
        "Это поле нельзя изменить: результат скопирован.",
        "This field can't be changed, so the result was copied.",
    ),

    // Quick Settings tile, holding the button
    "update.title" to arrayOf("Yangi versiya: {0}", "Новая версия: {0}", "New version: {0}"),
    "update.body" to arrayOf(
        "Yuklab oling va örnating: kiriş, sozlamalar va tarix saqlanib qoladi.",
        "Скачайте и установите: вход, настройки и история сохранятся.",
        "Download and install it: your sign-in, settings and history stay.",
    ),
    "update.action" to arrayOf("Yuklab oliş", "Скачать", "Download"),
    "tile.label" to arrayOf("Yozma tugmasi", "Кнопка Yozma", "Yozma button"),
    "settings.hold" to arrayOf(
        "Bosib turib gapiriş: tugmani bosib turing, qöyib yuborsangiz matn yoziladi.",
        "Удерживайте кнопку и говорите: отпустите, и текст появится.",
        "Hold the button and speak; let go and the text appears.",
    ),

    // The notification while the button is on
    "notify.channel" to arrayOf("Yozma tugmasi", "Кнопка Yozma", "Yozma button"),
    "notify.title" to arrayOf("Yozma tayyor", "Yozma готов", "Yozma is ready"),
    "notify.body" to arrayOf("Matn maydonida tugmani bosing", "Нажмите кнопку в поле ввода", "Tap the button in a text field"),
    "notify.stop" to arrayOf("Töxtatiş", "Остановить", "Stop"),
    // Inviting friends: the same words as the desktop's invite window.
    "invite.nav" to arrayOf("Döstlarni taklif qiliş", "Пригласить друзей", "Invite friends"),
    "invite.title" to arrayOf("Döstlaringizni taklif qiling", "Пригласите друзей", "Invite your friends"),
    "invite.body" to arrayOf(
        "Döstingiz havolangiz orqali kirib, Yozmada gapirib yoza boşlasa, ikkingizga ham {0} sözdan beriladi.",
        "Если друг придёт по вашей ссылке и начнёт диктовать в Yozma, вы оба получите по {0} слов.",
        "When a friend joins through your link and starts dictating in Yozma, you both get {0} words.",
    ),
    "invite.bodyTrial" to arrayOf(
        "Döstingiz havolangiz orqali kirib, Yozmada gapirib yoza boşlasa, unga {0} söz beriladi. {1} ta döstingiz boşlasa, sizga {2} kunlik [[Plus]] beriladi.",
        "Если друг придёт по вашей ссылке и начнёт диктовать в Yozma, он получит {0} слов. Когда начнут {1} друга, вы получите Plus на {2} дней.",
        "When a friend joins through your link and starts dictating in Yozma, they get {0} words. Once {1} friends start, you get {2} days of Plus.",
    ),
    "invite.cardBody" to arrayOf("Havolangizni ulaşing: ikkingizga ham {0} sözdan.", "Поделитесь ссылкой: вам обоим по {0} слов.", "Share your link: you both get {0} words."),
    "invite.cardTrial" to arrayOf(
        "{1} tadan {0} ta döst boşladi. Hammasi boşlasa, {2} kunlik [[Plus]].",
        "Начали {0} из {1}. Когда начнут все, Plus на {2} дней.",
        "{0} of {1} friends have started. When all have, {2} days of Plus.",
    ),
    "invite.linkLabel" to arrayOf("Sizning havolangiz", "Ваша ссылка", "Your link"),
    "invite.share" to arrayOf("Ulaşiş", "Поделиться", "Share"),
    "invite.copy" to arrayOf("Nusxa oliş", "Копировать", "Copy"),
    "invite.shareText" to arrayOf(
        "Yozmada gapirib yozaman, siz ham sinab köring: {0}",
        "Я печатаю голосом в Yozma, попробуйте и вы: {0}",
        "I type by voice with Yozma. Give it a try: {0}",
    ),
    "invite.say" to arrayOf(
        "Istalgan joyda “{0}” deng, havolangiz özi yoziladi.",
        "Скажите «{0}» где угодно, и Yozma вставит вашу ссылку.",
        "Say “{0}” anywhere and Yozma types your link.",
    ),
    "invite.invited" to arrayOf("Taklif qilingan", "Приглашено", "Invited"),
    "invite.qualified" to arrayOf("Boşlaganlar", "Начали", "Started"),
    "invite.earned" to arrayOf("Olingan söz", "Получено слов", "Words earned"),
    "invite.trialProgress" to arrayOf(
        "{1} tadan {0} ta döst boşladi. Hammasi boşlasa, {2} kunlik [[Plus]] va {3} söz olasiz.",
        "Начали {0} из {1}. Когда начнут все, вы получите Plus на {2} дней и {3} слов.",
        "{0} of {1} friends have started. When all have, you get {2} days of Plus and {3} words.",
    ),
    "invite.trialDone" to arrayOf("{0} kunlik [[Plus]] berildi.", "Plus на {0} дней уже ваш.", "Your {0} days of Plus are on."),
    "invite.fine" to arrayOf(
        "Söz döstingiz haqiqatan gapirib yozganidan keyin beriladi. Bir döst uçun bir marta.",
        "Слова начисляются, когда друг действительно начнёт диктовать. Один раз за каждого друга.",
        "Words come once your friend really dictates. Once per friend.",
    ),
    "invite.codeTitle" to arrayOf("Döstingiz kodi bormi?", "Есть код друга?", "Have a friend's code?"),
    "invite.apply" to arrayOf("Qöllaş", "Применить", "Apply"),
    "invite.codeInvalid" to arrayOf(
        "Bu kod yaroqsiz yoki uni endi kiritib bölmaydi.",
        "Этот код не подходит или его уже нельзя ввести.",
        "This code can't be used, or it's too late to enter one.",
    ),
    "invite.codeProblem" to arrayOf(
        "Hozir tekşirib bölmadi. Internetni tekşirib, qayta urinib köring.",
        "Сейчас не удалось проверить. Проверьте интернет и попробуйте ещё раз.",
        "Could not check it right now. Check your internet and try again.",
    ),
    "invite.codeDone" to arrayOf(
        "Kod qabul qilindi. Yozmada gapirib yoza boşlaganingizda söz beriladi.",
        "Код принят. Слова начислятся, когда вы начнёте диктовать в Yozma.",
        "Code accepted. Words come once you start dictating in Yozma.",
    ),
)

/** Every row, for the tests that prove no language is missing a text. */
internal fun allRows(): Map<String, Array<String>> = TEXTS
