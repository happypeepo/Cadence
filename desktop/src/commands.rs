//! Spoken voice-command parsing and text formatting helpers.
//!
//! Only entire normalized utterances match a command, so ordinary dictation containing command
//! phrases (e.g. "add a new line and then type best regards") is never intercepted.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    NewLine,
    NewParagraph,
    DeleteThat,
    Undo,
    SelectLastSentence,
    CapitalizeThat,
    StopListening,
    Send,
    SwitchLanguage(Option<String>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CustomAction {
    StopListening,
    SwitchLanguage(Option<String>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomCommand {
    pub phrase: String,
    pub action: CustomAction,
    pub language: Option<String>,
}

#[derive(Clone, Copy)]
enum Cmd {
    NewLine,
    NewParagraph,
    DeleteThat,
    Undo,
    SelectLastSentence,
    CapitalizeThat,
    StopListening,
    Send,
}

impl Cmd {
    fn into_command(self) -> Command {
        match self {
            Cmd::NewLine => Command::NewLine,
            Cmd::NewParagraph => Command::NewParagraph,
            Cmd::DeleteThat => Command::DeleteThat,
            Cmd::Undo => Command::Undo,
            Cmd::SelectLastSentence => Command::SelectLastSentence,
            Cmd::CapitalizeThat => Command::CapitalizeThat,
            Cmd::StopListening => Command::StopListening,
            Cmd::Send => Command::Send,
        }
    }
}

struct LangCommands {
    code: &'static str,
    commands: &'static [(&'static str, Cmd)],
    switch_prefixes: &'static [&'static str],
    switch_suffixes: &'static [&'static str],
    names: &'static [(&'static str, Option<&'static str>)],
}

const LANG_COMMANDS: &[LangCommands] = &[
    LangCommands {
        code: "en",
        commands: &[
            ("new line", Cmd::NewLine),
            ("newline", Cmd::NewLine),
            ("new paragraph", Cmd::NewParagraph),
            ("delete that", Cmd::DeleteThat),
            ("scratch that", Cmd::DeleteThat),
            ("undo", Cmd::Undo),
            ("undo that", Cmd::Undo),
            ("select last sentence", Cmd::SelectLastSentence),
            ("capitalize that", Cmd::CapitalizeThat),
            ("capitalise that", Cmd::CapitalizeThat),
            ("stop listening", Cmd::StopListening),
            ("stop dictation", Cmd::StopListening),
            ("send", Cmd::Send),
        ],
        switch_prefixes: &["switch to "],
        switch_suffixes: &[],
        names: &[
            ("arabic", Some("ar")),
            ("german", Some("de")),
            ("greek", Some("el")),
            ("english", Some("en")),
            ("spanish", Some("es")),
            ("french", Some("fr")),
            ("italian", Some("it")),
            ("japanese", Some("ja")),
            ("korean", Some("ko")),
            ("dutch", Some("nl")),
            ("polish", Some("pl")),
            ("portuguese", Some("pt")),
            ("vietnamese", Some("vi")),
            ("chinese", Some("zh")),
            ("mandarin", Some("zh")),
            ("mandarin chinese", Some("zh")),
            ("auto", None),
            ("automatic", None),
            ("detect automatically", None),
            ("auto detect", None),
            ("auto-detect", None),
        ],
    },
    LangCommands {
        code: "ar",
        commands: &[
            ("سطر جديد", Cmd::NewLine),
            ("فقرة جديدة", Cmd::NewParagraph),
            ("احذف ذلك", Cmd::DeleteThat),
            ("امسح ذلك", Cmd::DeleteThat),
            ("تراجع", Cmd::Undo),
            ("تراجع عن ذلك", Cmd::Undo),
            ("حدد الجملة الأخيرة", Cmd::SelectLastSentence),
            ("حرف كبير", Cmd::CapitalizeThat),
            ("توقف عن الاستماع", Cmd::StopListening),
            ("إيقاف الإملاء", Cmd::StopListening),
            ("أوقف الإملاء", Cmd::StopListening),
            ("إرسال", Cmd::Send),
            ("أرسل", Cmd::Send),
        ],
        switch_prefixes: &["التبديل إلى ", "تبديل إلى ", "تحويل إلى ", "انتقل إلى "],
        switch_suffixes: &[],
        names: &[
            ("العربية", Some("ar")),
            ("الألمانية", Some("de")),
            ("اليونانية", Some("el")),
            ("الإنجليزية", Some("en")),
            ("الإسبانية", Some("es")),
            ("الفرنسية", Some("fr")),
            ("الإيطالية", Some("it")),
            ("اليابانية", Some("ja")),
            ("الكورية", Some("ko")),
            ("الهولندية", Some("nl")),
            ("البولندية", Some("pl")),
            ("البرتغالية", Some("pt")),
            ("الفيتنامية", Some("vi")),
            ("الصينية", Some("zh")),
            ("تلقائي", None),
            ("التلقائي", None),
            ("auto", None),
        ],
    },
    LangCommands {
        code: "de",
        commands: &[
            ("neue zeile", Cmd::NewLine),
            ("neuer absatz", Cmd::NewParagraph),
            ("neuen absatz", Cmd::NewParagraph),
            ("lösche das", Cmd::DeleteThat),
            ("das löschen", Cmd::DeleteThat),
            ("streich das", Cmd::DeleteThat),
            ("rückgängig", Cmd::Undo),
            ("mach das rückgängig", Cmd::Undo),
            ("letzten satz auswählen", Cmd::SelectLastSentence),
            ("wähle den letzten satz", Cmd::SelectLastSentence),
            ("großschreiben", Cmd::CapitalizeThat),
            ("groß schreiben", Cmd::CapitalizeThat),
            ("hör auf zuzuhören", Cmd::StopListening),
            ("aufhören zuzuhören", Cmd::StopListening),
            ("diktat stoppen", Cmd::StopListening),
            ("diktat beenden", Cmd::StopListening),
            ("senden", Cmd::Send),
            ("abschicken", Cmd::Send),
        ],
        switch_prefixes: &["wechsle zu ", "wechsel zu ", "wechseln zu ", "wechsle auf "],
        switch_suffixes: &[],
        names: &[
            ("arabisch", Some("ar")),
            ("deutsch", Some("de")),
            ("griechisch", Some("el")),
            ("englisch", Some("en")),
            ("spanisch", Some("es")),
            ("französisch", Some("fr")),
            ("italienisch", Some("it")),
            ("japanisch", Some("ja")),
            ("koreanisch", Some("ko")),
            ("niederländisch", Some("nl")),
            ("polnisch", Some("pl")),
            ("portugiesisch", Some("pt")),
            ("vietnamesisch", Some("vi")),
            ("chinesisch", Some("zh")),
            ("mandarin", Some("zh")),
            ("auto", None),
            ("automatisch", None),
        ],
    },
    LangCommands {
        code: "el",
        commands: &[
            ("νέα γραμμή", Cmd::NewLine),
            ("νέα παράγραφος", Cmd::NewParagraph),
            ("διάγραψε αυτό", Cmd::DeleteThat),
            ("σβήσε αυτό", Cmd::DeleteThat),
            ("αναίρεση", Cmd::Undo),
            ("αναίρεσε αυτό", Cmd::Undo),
            ("επίλεξε την τελευταία πρόταση", Cmd::SelectLastSentence),
            ("κεφαλαίο", Cmd::CapitalizeThat),
            ("κάνε κεφαλαίο", Cmd::CapitalizeThat),
            ("σταμάτα να ακούς", Cmd::StopListening),
            ("σταμάτησε την υπαγόρευση", Cmd::StopListening),
            ("διακοπή υπαγόρευσης", Cmd::StopListening),
            ("αποστολή", Cmd::Send),
            ("στείλε", Cmd::Send),
        ],
        switch_prefixes: &["αλλαγή σε ", "άλλαξε σε "],
        switch_suffixes: &[],
        names: &[
            ("αραβικά", Some("ar")),
            ("γερμανικά", Some("de")),
            ("ελληνικά", Some("el")),
            ("αγγλικά", Some("en")),
            ("ισπανικά", Some("es")),
            ("γαλλικά", Some("fr")),
            ("ιταλικά", Some("it")),
            ("ιαπωνικά", Some("ja")),
            ("κορεατικά", Some("ko")),
            ("ολλανδικά", Some("nl")),
            ("πολωνικά", Some("pl")),
            ("πορτογαλικά", Some("pt")),
            ("βιετναμέζικα", Some("vi")),
            ("κινεζικά", Some("zh")),
            ("αυτόματα", None),
            ("αυτόματο", None),
            ("auto", None),
        ],
    },
    LangCommands {
        code: "es",
        commands: &[
            ("nueva línea", Cmd::NewLine),
            ("salto de línea", Cmd::NewLine),
            ("nuevo párrafo", Cmd::NewParagraph),
            ("borra eso", Cmd::DeleteThat),
            ("elimina eso", Cmd::DeleteThat),
            ("deshacer", Cmd::Undo),
            ("deshaz eso", Cmd::Undo),
            ("selecciona la última oración", Cmd::SelectLastSentence),
            ("selecciona la última frase", Cmd::SelectLastSentence),
            ("pon mayúscula", Cmd::CapitalizeThat),
            ("en mayúscula", Cmd::CapitalizeThat),
            ("deja de escuchar", Cmd::StopListening),
            ("detener dictado", Cmd::StopListening),
            ("para el dictado", Cmd::StopListening),
            ("enviar", Cmd::Send),
            ("envía", Cmd::Send),
        ],
        switch_prefixes: &["cambia a ", "cambiar a ", "pasa a "],
        switch_suffixes: &[],
        names: &[
            ("árabe", Some("ar")),
            ("alemán", Some("de")),
            ("griego", Some("el")),
            ("inglés", Some("en")),
            ("español", Some("es")),
            ("francés", Some("fr")),
            ("italiano", Some("it")),
            ("japonés", Some("ja")),
            ("coreano", Some("ko")),
            ("neerlandés", Some("nl")),
            ("holandés", Some("nl")),
            ("polaco", Some("pl")),
            ("portugués", Some("pt")),
            ("vietnamita", Some("vi")),
            ("chino", Some("zh")),
            ("mandarín", Some("zh")),
            ("auto", None),
            ("automático", None),
        ],
    },
    LangCommands {
        code: "fr",
        commands: &[
            ("nouvelle ligne", Cmd::NewLine),
            ("à la ligne", Cmd::NewLine),
            ("nouveau paragraphe", Cmd::NewParagraph),
            ("efface ça", Cmd::DeleteThat),
            ("supprime ça", Cmd::DeleteThat),
            ("annule", Cmd::Undo),
            ("annuler", Cmd::Undo),
            ("annule ça", Cmd::Undo),
            ("sélectionne la dernière phrase", Cmd::SelectLastSentence),
            ("mets une majuscule", Cmd::CapitalizeThat),
            ("majuscule", Cmd::CapitalizeThat),
            ("arrête d'écouter", Cmd::StopListening),
            ("arrêter d'écouter", Cmd::StopListening),
            ("arrête la dictée", Cmd::StopListening),
            ("stop dictée", Cmd::StopListening),
            ("envoie", Cmd::Send),
            ("envoyer", Cmd::Send),
        ],
        switch_prefixes: &["passe en ", "passer en "],
        switch_suffixes: &[],
        names: &[
            ("arabe", Some("ar")),
            ("allemand", Some("de")),
            ("grec", Some("el")),
            ("anglais", Some("en")),
            ("espagnol", Some("es")),
            ("français", Some("fr")),
            ("italien", Some("it")),
            ("japonais", Some("ja")),
            ("coréen", Some("ko")),
            ("néerlandais", Some("nl")),
            ("polonais", Some("pl")),
            ("portugais", Some("pt")),
            ("vietnamien", Some("vi")),
            ("chinois", Some("zh")),
            ("mandarin", Some("zh")),
            ("auto", None),
            ("automatique", None),
        ],
    },
    LangCommands {
        code: "it",
        commands: &[
            ("nuova riga", Cmd::NewLine),
            ("a capo", Cmd::NewLine),
            ("nuovo paragrafo", Cmd::NewParagraph),
            ("cancella questo", Cmd::DeleteThat),
            ("elimina questo", Cmd::DeleteThat),
            ("annulla", Cmd::Undo),
            ("annulla questo", Cmd::Undo),
            ("seleziona l'ultima frase", Cmd::SelectLastSentence),
            ("metti la maiuscola", Cmd::CapitalizeThat),
            ("maiuscola", Cmd::CapitalizeThat),
            ("smetti di ascoltare", Cmd::StopListening),
            ("ferma la dettatura", Cmd::StopListening),
            ("stop dettatura", Cmd::StopListening),
            ("invia", Cmd::Send),
        ],
        switch_prefixes: &["passa all'", "passa al ", "passa a ", "passa in "],
        switch_suffixes: &[],
        names: &[
            ("arabo", Some("ar")),
            ("tedesco", Some("de")),
            ("greco", Some("el")),
            ("inglese", Some("en")),
            ("spagnolo", Some("es")),
            ("francese", Some("fr")),
            ("italiano", Some("it")),
            ("giapponese", Some("ja")),
            ("coreano", Some("ko")),
            ("olandese", Some("nl")),
            ("polacco", Some("pl")),
            ("portoghese", Some("pt")),
            ("vietnamita", Some("vi")),
            ("cinese", Some("zh")),
            ("mandarino", Some("zh")),
            ("auto", None),
            ("automatico", None),
        ],
    },
    LangCommands {
        code: "ja",
        commands: &[
            ("改行", Cmd::NewLine),
            ("新しい行", Cmd::NewLine),
            ("新しい段落", Cmd::NewParagraph),
            ("段落", Cmd::NewParagraph),
            ("それを削除", Cmd::DeleteThat),
            ("取り消し", Cmd::DeleteThat),
            ("今のを削除", Cmd::DeleteThat),
            ("元に戻す", Cmd::Undo),
            ("最後の文を選択", Cmd::SelectLastSentence),
            ("大文字にする", Cmd::CapitalizeThat),
            ("先頭を大文字", Cmd::CapitalizeThat),
            ("聞き取り停止", Cmd::StopListening),
            ("音声入力を停止", Cmd::StopListening),
            ("ディクテーションを停止", Cmd::StopListening),
            ("聞き取りを止めて", Cmd::StopListening),
            ("送信", Cmd::Send),
        ],
        switch_prefixes: &[],
        switch_suffixes: &["に切り替え", "に切り替えて", "へ切り替え"],
        names: &[
            ("アラビア語", Some("ar")),
            ("ドイツ語", Some("de")),
            ("ギリシャ語", Some("el")),
            ("英語", Some("en")),
            ("スペイン語", Some("es")),
            ("フランス語", Some("fr")),
            ("イタリア語", Some("it")),
            ("日本語", Some("ja")),
            ("韓国語", Some("ko")),
            ("オランダ語", Some("nl")),
            ("ポーランド語", Some("pl")),
            ("ポルトガル語", Some("pt")),
            ("ベトナム語", Some("vi")),
            ("中国語", Some("zh")),
            ("自動", None),
            ("自動検出", None),
        ],
    },
    LangCommands {
        code: "ko",
        commands: &[
            ("줄바꿈", Cmd::NewLine),
            ("줄 바꿈", Cmd::NewLine),
            ("새 줄", Cmd::NewLine),
            ("새 단락", Cmd::NewParagraph),
            ("새 문단", Cmd::NewParagraph),
            ("그거 지워", Cmd::DeleteThat),
            ("방금 거 삭제", Cmd::DeleteThat),
            ("실행 취소", Cmd::Undo),
            ("되돌리기", Cmd::Undo),
            ("마지막 문장 선택", Cmd::SelectLastSentence),
            ("대문자로", Cmd::CapitalizeThat),
            ("첫 글자 대문자", Cmd::CapitalizeThat),
            ("듣기 중지", Cmd::StopListening),
            ("받아쓰기 중지", Cmd::StopListening),
            ("음성 입력 중지", Cmd::StopListening),
            ("전송", Cmd::Send),
            ("보내기", Cmd::Send),
        ],
        switch_prefixes: &[],
        // Longer particles come first so "자동으로 전환" leaves "자동", not "자동으".
        switch_suffixes: &["으로 전환", "로 전환", "으로 바꿔", "로 바꿔"],
        names: &[
            ("아랍어", Some("ar")),
            ("독일어", Some("de")),
            ("그리스어", Some("el")),
            ("영어", Some("en")),
            ("스페인어", Some("es")),
            ("프랑스어", Some("fr")),
            ("이탈리아어", Some("it")),
            ("일본어", Some("ja")),
            ("한국어", Some("ko")),
            ("네덜란드어", Some("nl")),
            ("폴란드어", Some("pl")),
            ("포르투갈어", Some("pt")),
            ("베트남어", Some("vi")),
            ("중국어", Some("zh")),
            ("자동", None),
            ("자동 감지", None),
        ],
    },
    LangCommands {
        code: "nl",
        commands: &[
            ("nieuwe regel", Cmd::NewLine),
            ("nieuwe alinea", Cmd::NewParagraph),
            ("nieuwe paragraaf", Cmd::NewParagraph),
            ("verwijder dat", Cmd::DeleteThat),
            ("wis dat", Cmd::DeleteThat),
            ("ongedaan maken", Cmd::Undo),
            ("maak ongedaan", Cmd::Undo),
            ("selecteer laatste zin", Cmd::SelectLastSentence),
            ("hoofdletter", Cmd::CapitalizeThat),
            ("zet met hoofdletter", Cmd::CapitalizeThat),
            ("stop met luisteren", Cmd::StopListening),
            ("stop dicteren", Cmd::StopListening),
            ("verstuur", Cmd::Send),
            ("verzenden", Cmd::Send),
        ],
        switch_prefixes: &["schakel over naar ", "wissel naar "],
        switch_suffixes: &[],
        names: &[
            ("arabisch", Some("ar")),
            ("duits", Some("de")),
            ("grieks", Some("el")),
            ("engels", Some("en")),
            ("spaans", Some("es")),
            ("frans", Some("fr")),
            ("italiaans", Some("it")),
            ("japans", Some("ja")),
            ("koreaans", Some("ko")),
            ("nederlands", Some("nl")),
            ("pools", Some("pl")),
            ("portugees", Some("pt")),
            ("vietnamees", Some("vi")),
            ("chinees", Some("zh")),
            ("mandarijn", Some("zh")),
            ("auto", None),
            ("automatisch", None),
        ],
    },
    LangCommands {
        code: "pl",
        commands: &[
            ("nowa linia", Cmd::NewLine),
            ("nowy wiersz", Cmd::NewLine),
            ("nowy akapit", Cmd::NewParagraph),
            ("usuń to", Cmd::DeleteThat),
            ("skasuj to", Cmd::DeleteThat),
            ("cofnij", Cmd::Undo),
            ("cofnij to", Cmd::Undo),
            ("zaznacz ostatnie zdanie", Cmd::SelectLastSentence),
            ("wielka litera", Cmd::CapitalizeThat),
            ("duża litera", Cmd::CapitalizeThat),
            ("przestań słuchać", Cmd::StopListening),
            ("zatrzymaj dyktowanie", Cmd::StopListening),
            ("koniec dyktowania", Cmd::StopListening),
            ("wyślij", Cmd::Send),
        ],
        switch_prefixes: &["przełącz na ", "zmień na "],
        switch_suffixes: &[],
        names: &[
            ("arabski", Some("ar")),
            ("niemiecki", Some("de")),
            ("grecki", Some("el")),
            ("angielski", Some("en")),
            ("hiszpański", Some("es")),
            ("francuski", Some("fr")),
            ("włoski", Some("it")),
            ("japoński", Some("ja")),
            ("koreański", Some("ko")),
            ("niderlandzki", Some("nl")),
            ("holenderski", Some("nl")),
            ("polski", Some("pl")),
            ("portugalski", Some("pt")),
            ("wietnamski", Some("vi")),
            ("chiński", Some("zh")),
            ("mandaryński", Some("zh")),
            ("auto", None),
            ("automatyczny", None),
            ("automatycznie", None),
        ],
    },
    LangCommands {
        code: "pt",
        commands: &[
            ("nova linha", Cmd::NewLine),
            ("quebra de linha", Cmd::NewLine),
            ("novo parágrafo", Cmd::NewParagraph),
            ("apaga isso", Cmd::DeleteThat),
            ("apagar isso", Cmd::DeleteThat),
            ("exclui isso", Cmd::DeleteThat),
            ("desfazer", Cmd::Undo),
            ("desfaz isso", Cmd::Undo),
            ("seleciona a última frase", Cmd::SelectLastSentence),
            ("selecionar a última frase", Cmd::SelectLastSentence),
            ("coloca em maiúscula", Cmd::CapitalizeThat),
            ("maiúscula", Cmd::CapitalizeThat),
            ("para de ouvir", Cmd::StopListening),
            ("parar de ouvir", Cmd::StopListening),
            ("parar ditado", Cmd::StopListening),
            ("para o ditado", Cmd::StopListening),
            ("enviar", Cmd::Send),
            ("envia", Cmd::Send),
        ],
        switch_prefixes: &["mudar para ", "muda para ", "mude para ", "trocar para "],
        switch_suffixes: &[],
        names: &[
            ("árabe", Some("ar")),
            ("alemão", Some("de")),
            ("grego", Some("el")),
            ("inglês", Some("en")),
            ("espanhol", Some("es")),
            ("francês", Some("fr")),
            ("italiano", Some("it")),
            ("japonês", Some("ja")),
            ("coreano", Some("ko")),
            ("holandês", Some("nl")),
            ("neerlandês", Some("nl")),
            ("polonês", Some("pl")),
            ("português", Some("pt")),
            ("vietnamita", Some("vi")),
            ("chinês", Some("zh")),
            ("mandarim", Some("zh")),
            ("auto", None),
            ("automático", None),
        ],
    },
    LangCommands {
        code: "vi",
        commands: &[
            ("xuống dòng", Cmd::NewLine),
            ("dòng mới", Cmd::NewLine),
            ("đoạn mới", Cmd::NewParagraph),
            ("đoạn văn mới", Cmd::NewParagraph),
            ("xóa cái đó", Cmd::DeleteThat),
            ("xóa câu đó", Cmd::DeleteThat),
            ("hoàn tác", Cmd::Undo),
            ("chọn câu cuối", Cmd::SelectLastSentence),
            ("viết hoa", Cmd::CapitalizeThat),
            ("ngừng nghe", Cmd::StopListening),
            ("dừng nghe", Cmd::StopListening),
            ("dừng đọc chính tả", Cmd::StopListening),
            ("gửi", Cmd::Send),
        ],
        switch_prefixes: &["chuyển sang ", "đổi sang "],
        switch_suffixes: &[],
        names: &[
            ("tiếng ả rập", Some("ar")),
            ("tiếng đức", Some("de")),
            ("tiếng hy lạp", Some("el")),
            ("tiếng anh", Some("en")),
            ("tiếng tây ban nha", Some("es")),
            ("tiếng pháp", Some("fr")),
            ("tiếng ý", Some("it")),
            ("tiếng nhật", Some("ja")),
            ("tiếng hàn", Some("ko")),
            ("tiếng hà lan", Some("nl")),
            ("tiếng ba lan", Some("pl")),
            ("tiếng bồ đào nha", Some("pt")),
            ("tiếng việt", Some("vi")),
            ("tiếng trung", Some("zh")),
            ("tự động", None),
            ("auto", None),
        ],
    },
    LangCommands {
        code: "zh",
        commands: &[
            ("换行", Cmd::NewLine),
            ("新行", Cmd::NewLine),
            ("新段落", Cmd::NewParagraph),
            ("分段", Cmd::NewParagraph),
            ("删除那个", Cmd::DeleteThat),
            ("删掉刚才那句", Cmd::DeleteThat),
            ("撤销", Cmd::Undo),
            ("选择上一句", Cmd::SelectLastSentence),
            ("选中上一句", Cmd::SelectLastSentence),
            ("首字母大写", Cmd::CapitalizeThat),
            ("停止聆听", Cmd::StopListening),
            ("停止听写", Cmd::StopListening),
            ("停止识别", Cmd::StopListening),
            ("发送", Cmd::Send),
        ],
        switch_prefixes: &["切换到", "切换为", "换成"],
        switch_suffixes: &[],
        names: &[
            ("阿拉伯语", Some("ar")),
            ("德语", Some("de")),
            ("希腊语", Some("el")),
            ("英文", Some("en")),
            ("英语", Some("en")),
            ("西班牙语", Some("es")),
            ("法语", Some("fr")),
            ("意大利语", Some("it")),
            ("日语", Some("ja")),
            ("韩语", Some("ko")),
            ("荷兰语", Some("nl")),
            ("波兰语", Some("pl")),
            ("葡萄牙语", Some("pt")),
            ("越南语", Some("vi")),
            ("中文", Some("zh")),
            ("汉语", Some("zh")),
            ("普通话", Some("zh")),
            ("自动", None),
            ("自动检测", None),
        ],
    },
];

fn is_outer_punct(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '.' | ','
                | '!'
                | '?'
                | '"'
                | '\''
                | ';'
                | '“'
                | '”'
                | '‘'
                | '’'
                | '«'
                | '»'
                | '。'
                | '、'
                | '！'
                | '？'
                | '：'
                | '，'
                | '「'
                | '」'
                | '؟'
                | '،'
        )
}

fn normalize_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn strip_wake_prefix(s: &str) -> &str {
    for prefix in ["hey cadence", "cadence"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            if rest.starts_with(|c: char| {
                c.is_whitespace() || matches!(c, ',' | ':' | '，' | '：' | '、' | '،')
            }) {
                return rest
                    .trim_start_matches(|c: char| is_outer_punct(c) || c == ':')
                    .trim_matches(is_outer_punct);
            }
        }
    }
    s
}

pub(crate) fn base_lang(code: &str) -> String {
    code.split(['-', '_']).next().unwrap_or(code).to_ascii_lowercase()
}

pub(crate) fn normalize_phrase(text: &str) -> String {
    let collapsed = normalize_text(text);
    let trimmed = collapsed.trim_matches(is_outer_punct);
    strip_wake_prefix(trimmed).to_string()
}

pub(crate) fn match_language_name(target: &str, active_lang: Option<&str>) -> Option<Option<String>> {
    let target = target.trim();
    if target.is_empty() {
        return None;
    }
    let check_all = active_lang
        .map(str::trim)
        .is_none_or(|l| l.is_empty() || l.eq_ignore_ascii_case("auto"));
    if check_all {
        for table in LANG_COMMANDS {
            for &(name, code) in table.names {
                if target == name {
                    return Some(code.map(str::to_string));
                }
            }
        }
        return None;
    }
    let base = base_lang(active_lang.unwrap().trim());
    LANG_COMMANDS
        .iter()
        .find(|table| table.code == base)
        .and_then(|table| {
            table
                .names
                .iter()
                .find(|&&(name, _)| target == name)
                .map(|&(_, code)| code.map(str::to_string))
        })
}

fn lang_matches(filter: &str, active: Option<&str>) -> bool {
    let f = filter.trim();
    if f.is_empty() {
        return true;
    }
    let Some(a) = active.map(str::trim).filter(|s| !s.is_empty()) else {
        return f.eq_ignore_ascii_case("auto");
    };
    if f.eq_ignore_ascii_case(a) {
        return true;
    }
    base_lang(f) == base_lang(a) && !(f.contains(['-', '_']) && a.contains(['-', '_']))
}

fn match_lang_table(table: &LangCommands, phrase: &str) -> Option<Command> {
    for &(pat, cmd) in table.commands {
        if phrase == pat {
            return Some(cmd.into_command());
        }
    }
    for &prefix in table.switch_prefixes {
        if let Some(rest) = phrase.strip_prefix(prefix) {
            let target = rest.trim();
            for &(name, code) in table.names {
                if target == name {
                    return Some(Command::SwitchLanguage(code.map(str::to_string)));
                }
            }
        }
    }
    for &suffix in table.switch_suffixes {
        if let Some(rest) = phrase.strip_suffix(suffix) {
            let target = rest.trim();
            for &(name, code) in table.names {
                if target == name {
                    return Some(Command::SwitchLanguage(code.map(str::to_string)));
                }
            }
        }
    }
    None
}

pub fn language_name(code: &str) -> &str {
    match code {
        "ar" => "arabic",
        "de" => "german",
        "el" => "greek",
        "en" => "english",
        "es" => "spanish",
        "fr" => "french",
        "it" => "italian",
        "ja" => "japanese",
        "ko" => "korean",
        "nl" => "dutch",
        "pl" => "polish",
        "pt" => "portuguese",
        "vi" => "vietnamese",
        "zh" => "chinese",
        other => other,
    }
}

/// Parses an entire spoken utterance into a `Command` using English built-ins.
pub fn parse(text: &str) -> Option<Command> {
    parse_with_options(text, Some("en"), &[])
}

/// Parses an entire spoken utterance into a `Command`, checking user-defined custom triggers
/// before built-in commands for `active_lang` (or all 14 Nano languages when `None`/`"auto"`).
pub fn parse_with_options(
    text: &str,
    active_lang: Option<&str>,
    custom: &[CustomCommand],
) -> Option<Command> {
    let collapsed = normalize_text(text);
    let trimmed = collapsed.trim_matches(is_outer_punct);
    let phrase = strip_wake_prefix(trimmed);
    if phrase.is_empty() {
        return None;
    }

    for rule in custom {
        if rule
            .language
            .as_deref()
            .is_some_and(|filter| !lang_matches(filter, active_lang))
        {
            continue;
        }
        let norm_rule = normalize_text(&rule.phrase);
        let rule_phrase = strip_wake_prefix(norm_rule.trim_matches(is_outer_punct));
        if !rule_phrase.is_empty() && phrase == rule_phrase {
            return Some(match &rule.action {
                CustomAction::StopListening => Command::StopListening,
                CustomAction::SwitchLanguage(lang) => Command::SwitchLanguage(lang.clone()),
            });
        }
    }

    let check_all = active_lang
        .map(str::trim)
        .is_none_or(|l| l.is_empty() || l.eq_ignore_ascii_case("auto"));
    if check_all {
        return LANG_COMMANDS.iter().find_map(|table| match_lang_table(table, phrase));
    }

    let base = base_lang(active_lang.unwrap().trim());
    LANG_COMMANDS
        .iter()
        .find(|table| table.code == base)
        .and_then(|table| match_lang_table(table, phrase))
}

/// Parses a spoken utterance into a gated [`crate::intent::IntentDecision`].
///
/// Checks exact custom and built-in commands first (confidence `1.0`), then optionally delegates
/// natural-phrasing classification to `classifier` after enforcing the strict dictation safety
/// guard. Every match is evaluated through `gate`, preserving the invariant that destructive
/// commands (`Send`, `DeleteThat`, and `Undo` when flagged risky) never auto-act.
pub fn parse_with_intent(
    text: &str,
    active_lang: Option<&str>,
    custom: &[CustomCommand],
    classifier: Option<&dyn crate::intent::IntentClassifier>,
    gate: &crate::intent::ConfidenceGate,
) -> Option<crate::intent::IntentDecision> {
    if let Some(command) = parse_with_options(text, active_lang, custom) {
        let (verdict, risk) = gate.evaluate(&command, 1.0);
        return Some(crate::intent::IntentDecision {
            command,
            confidence: 1.0,
            risk,
            verdict,
            source: crate::intent::IntentSource::Exact,
        });
    }

    let clf = classifier?;
    if !crate::intent::passes_dictation_safety_guard(text, crate::intent::DEFAULT_MAX_COMMAND_WORDS)
    {
        return None;
    }

    let pred = clf.classify(text, active_lang)?;
    let (verdict, risk) = gate.evaluate(&pred.command, pred.confidence);
    let confidence = if pred.confidence.is_finite() {
        pred.confidence.clamp(0.0, 1.0)
    } else {
        0.0
    };
    Some(crate::intent::IntentDecision {
        command: pred.command,
        confidence,
        risk,
        verdict,
        source: pred.source,
    })
}

/// Short human-readable label for the UI / last-action display.
pub fn label(cmd: &Command) -> String {
    match cmd {
        Command::NewLine => "command: new line".into(),
        Command::NewParagraph => "command: new paragraph".into(),
        Command::DeleteThat => "command: delete that".into(),
        Command::Undo => "command: undo".into(),
        Command::SelectLastSentence => "command: select last sentence".into(),
        Command::CapitalizeThat => "command: capitalize that".into(),
        Command::StopListening => "command: stop listening".into(),
        Command::Send => "command: send".into(),
        Command::SwitchLanguage(None) => "command: switch to auto".into(),
        Command::SwitchLanguage(Some(code)) => format!("command: switch to {}", language_name(code)),
    }
}

/// Uppercases the first alphabetic character in `text`, preserving leading whitespace and quotes.
pub fn capitalize_first(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut done = false;
    for c in text.chars() {
        if !done && c.is_alphabetic() {
            out.extend(c.to_uppercase());
            done = true;
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_command_with_case_punctuation_and_wake_prefix() {
        let cases = [
            ("new line", Command::NewLine),
            ("  NewLine! ", Command::NewLine),
            ("Hey Cadence, new line.", Command::NewLine),
            ("New paragraph.", Command::NewParagraph),
            ("cadence:   new   paragraph?", Command::NewParagraph),
            ("Delete that.", Command::DeleteThat),
            ("Hey Cadence scratch that!", Command::DeleteThat),
            ("Undo.", Command::Undo),
            ("  \"Undo that!\" ", Command::Undo),
            ("Select last sentence.", Command::SelectLastSentence),
            ("Cadence, select last sentence.", Command::SelectLastSentence),
            ("Capitalize that.", Command::CapitalizeThat),
            ("hey cadence, capitalise that!", Command::CapitalizeThat),
            ("Stop listening.", Command::StopListening),
            ("Cadence stop dictation?", Command::StopListening),
            ("Send!", Command::Send),
            ("Hey Cadence: send.", Command::Send),
            ("Switch to Arabic.", Command::SwitchLanguage(Some("ar".into()))),
            ("Switch to German.", Command::SwitchLanguage(Some("de".into()))),
            ("Switch to Greek.", Command::SwitchLanguage(Some("el".into()))),
            ("Switch to English.", Command::SwitchLanguage(Some("en".into()))),
            ("Switch to Spanish.", Command::SwitchLanguage(Some("es".into()))),
            ("Hey Cadence, switch to French!", Command::SwitchLanguage(Some("fr".into()))),
            ("Switch to Italian.", Command::SwitchLanguage(Some("it".into()))),
            ("Switch to Japanese.", Command::SwitchLanguage(Some("ja".into()))),
            ("Switch to Korean.", Command::SwitchLanguage(Some("ko".into()))),
            ("Switch to Dutch.", Command::SwitchLanguage(Some("nl".into()))),
            ("Switch to Polish.", Command::SwitchLanguage(Some("pl".into()))),
            ("Switch to Portuguese.", Command::SwitchLanguage(Some("pt".into()))),
            ("Switch to Vietnamese.", Command::SwitchLanguage(Some("vi".into()))),
            ("Switch to Chinese.", Command::SwitchLanguage(Some("zh".into()))),
            ("Cadence, switch to Mandarin.", Command::SwitchLanguage(Some("zh".into()))),
            ("Switch to auto.", Command::SwitchLanguage(None)),
            ("Switch to automatic.", Command::SwitchLanguage(None)),
            ("Hey Cadence, switch to detect automatically!", Command::SwitchLanguage(None)),
        ];

        for (input, expected) in cases {
            assert_eq!(parse(input), Some(expected), "failed for {input:?}");
        }
    }

    #[test]
    fn rejects_non_command_dictation_with_zero_false_positives() {
        // Every non-command prompt from bench/dictation.py plus tricky near-misses.
        let non_commands = [
            "Hi Priya, thanks for the notes.",
            "Can we move the standup to 9:30 tomorrow?",
            "Email jane.doe@example.com about the invoice.",
            "The meeting is on March 3rd at 4:30 PM.",
            "Rename the function parse_config to load_settings.",
            "Set the timeout to 250 milliseconds.",
            "Send $25 to Mateo for the tickets.",
            "send twenty five dollars to Mateo for the tickets",
            "My phone number is 555, 123, 4567.",
            "The build failed on line 42 of main.rs.",
            "Call getUserById with the session token.",
            "Please review pull request 1204 before Friday.",
            "Siobhan and Nguyen will join the call from Dublin.",
            "\"Ship it\" is not a plan.",
            "The API returns a 404 when the user ID is missing.",
            "Add a new line and then type best regards.",
            "add a new line and then type best regards",
            "We grew revenue by 12.5% last quarter.",
            "Install numpy with pip and pin version 2.1.",
            "Kowalski said the deadline is the 15th!",
            "Let's sync with Aiko and Oluwaseun after lunch.",
            "The variable is called max_retries in snake case.",
            "Book a table for 6 at 7:15 on Saturday.",
            "cd into the src folder and run cargo test.",
            "The server at 192.168.1.10 is down.",
            "Forward this to support@cadence.dev with the logs attached.",
            "My flight is UA837 leaving at 6 AM.",
            "Use git rebase -i to squash the last three commits.",
            "Dr. Okonkwo prescribed it twice a day for 10 days.",
            "The latency dropped from 200 to 114 milliseconds.",
            "Set the color to #ff5733.",
            "Quick reminder: the offsite starts at 8 sharp.",
            "Ask Zhang Wei whether the Q3 report is final.",
            "The docs live at docs.cadence.dev/setup.",
            "Ping me on Slack if the deploy breaks again.",
            "The order total was $119.99.",
            "Import torch from the requirements file and remove tensorflow.",
            "Undo that change.",
            "Please undo.",
            "Don't delete that file.",
            "Switch to dark mode.",
            "Switch to it later.",
            "Cadence.",
            "Hey Cadence,",
            "Cadence's undo buffer",
            "",
            "   ...   ",
        ];

        for text in non_commands {
            assert_eq!(parse(text), None, "false positive for {text:?}");
        }
    }

    #[test]
    fn formats_labels() {
        assert_eq!(label(&Command::NewParagraph), "command: new paragraph");
        assert_eq!(label(&Command::SwitchLanguage(Some("fr".into()))), "command: switch to french");
        assert_eq!(label(&Command::SwitchLanguage(None)), "command: switch to auto");
        assert_eq!(label(&Command::StopListening), "command: stop listening");
    }

    #[test]
    fn capitalizes_first_alphabetic_character() {
        assert_eq!(capitalize_first(""), "");
        assert_eq!(capitalize_first("   "), "   ");
        assert_eq!(capitalize_first("hello world"), "Hello world");
        assert_eq!(capitalize_first("  hello world"), "  Hello world");
        assert_eq!(capitalize_first("\"hello world\""), "\"Hello world\"");
        assert_eq!(capitalize_first("  'single quoted'"), "  'Single quoted'");
        assert_eq!(capitalize_first("123 abc"), "123 Abc");
        assert_eq!(capitalize_first("123!?"), "123!?");
        assert_eq!(capitalize_first("Already capitalized"), "Already capitalized");
        assert_eq!(capitalize_first("école"), "École");
    }

    #[test]
    fn parses_stop_listening_and_switch_language_in_all_14_nano_languages() {
        let cases: &[(&str, &str, &str, &str)] = &[
            ("ar", "توقف عن الاستماع؟", "سطر جديد،", "«التبديل إلى الإنجليزية»"),
            ("de", "Diktat stoppen!", "Neue Zeile.", "Wechsle zu Englisch!"),
            ("el", "Σταμάτα να ακούς;", "Νέα γραμμή.", "Αλλαγή σε αγγλικά;"),
            ("en", "Stop listening!", "New line.", "Switch to English."),
            ("es", "Deja de escuchar!", "Nueva línea.", "Cambia a inglés."),
            ("fr", "«Arrête d'écouter»!", "Nouvelle ligne.", "Passe en anglais."),
            ("it", "Smetti di ascoltare!", "Nuova riga.", "Passa all'inglese."),
            ("ja", "「聞き取り停止！」", "改行。", "英語に切り替え！"),
            ("ko", "듣기 중지！", "줄바꿈。", "영어로 전환."),
            ("nl", "Stop met luisteren!", "Nieuwe regel.", "Schakel over naar Engels."),
            ("pl", "Przestań słuchać!", "Nowa linia.", "Przełącz na angielski."),
            ("pt", "Para de ouvir!", "Nova linha.", "Mudar para inglês."),
            ("vi", "Ngừng nghe!", "Xuống dòng.", "Chuyển sang tiếng Anh."),
            ("zh", "「停止听写。」", "换行！", "切换到英文，"),
        ];

        assert_eq!(cases.len(), 14);
        for &(lang, stop, newline, switch_en) in cases {
            assert_eq!(
                parse_with_options(stop, Some(lang), &[]),
                Some(Command::StopListening),
                "stop failed for {lang}: {stop:?}"
            );
            assert_eq!(
                parse_with_options(newline, Some(lang), &[]),
                Some(Command::NewLine),
                "newline failed for {lang}: {newline:?}"
            );
            assert_eq!(
                parse_with_options(switch_en, Some(lang), &[]),
                Some(Command::SwitchLanguage(Some("en".into()))),
                "switch_en failed for {lang}: {switch_en:?}"
            );
            // Auto/None mode recognizes commands across all 14 languages.
            assert_eq!(
                parse_with_options(stop, None, &[]),
                Some(Command::StopListening),
                "auto(None) stop failed for {lang}: {stop:?}"
            );
            assert_eq!(
                parse_with_options(switch_en, Some("auto"), &[]),
                Some(Command::SwitchLanguage(Some("en".into()))),
                "auto switch_en failed for {lang}: {switch_en:?}"
            );
        }

        // Region subtags map to their base ISO code.
        assert_eq!(
            parse_with_options("Hey Cadence： 换行。", Some("zh-CN"), &[]),
            Some(Command::NewLine)
        );
        assert_eq!(
            parse_with_options("Cadence، توقف عن الاستماع؟", Some("ar-SA"), &[]),
            Some(Command::StopListening)
        );
        // Auto language switching works in localized forms.
        assert_eq!(
            parse_with_options("자동으로 전환。", Some("ko"), &[]),
            Some(Command::SwitchLanguage(None))
        );
        assert_eq!(
            parse_with_options("Passa in automatico.", Some("it"), &[]),
            Some(Command::SwitchLanguage(None))
        );
        // Non-English phrases do not misfire when locked to English.
        assert_eq!(parse_with_options("Nouvelle ligne.", Some("en"), &[]), None);
    }

    #[test]
    fn rejects_partial_sentences_in_non_english_languages() {
        let cases = [
            ("fr", "Je vais envoyer le mail"),
            ("de", "Bitte mach eine neue Zeile am Ende"),
            ("ja", "今日は新しい段落を書きます"),
            ("es", "Voy a dejar de escuchar la radio"),
            ("zh", "我想切换到英文模式写邮件"),
            ("ko", "내일 영어로 전환 할 예정입니다"),
            ("ar", "أريد كتابة سطر جديد في الرسالة"),
            ("el", "Θέλω να γράψω μια νέα γραμμή εδώ"),
            ("it", "Domani passa all'inglese per la riunione"),
            ("nl", "Kun je een nieuwe regel toevoegen?"),
            ("pl", "Proszę przełącz na angielski później"),
            ("pt", "Vou mudar para inglês agora mesmo"),
            ("vi", "Tôi sẽ chuyển sang tiếng Anh sau"),
            ("fr", "«Je vais envoyer le mail.»"),
            ("xx", "stop listening"),
        ];

        for (lang, text) in cases {
            assert_eq!(
                parse_with_options(text, Some(lang), &[]),
                None,
                "false positive for ({lang}, {text:?})"
            );
        }
    }

    #[test]
    fn custom_triggers_match_exact_normalized_phrase_and_respect_language_filter() {
        let rules = [
            CustomCommand {
                phrase: "  Wrap Up! ".into(),
                action: CustomAction::StopListening,
                language: Some("EN".into()),
            },
            CustomCommand {
                phrase: "mode français。".into(),
                action: CustomAction::SwitchLanguage(Some("fr".into())),
                language: None,
            },
            CustomCommand {
                // Overrides built-in "new line" when active language matches.
                phrase: "new line".into(),
                action: CustomAction::StopListening,
                language: Some("en-US".into()),
            },
            CustomCommand {
                phrase: "all done".into(),
                action: CustomAction::SwitchLanguage(None),
                language: Some("auto".into()),
            },
        ];

        // Exact normalized match with wake prefix and Unicode punctuation.
        assert_eq!(
            parse_with_options("Hey Cadence, «wrap   up»！", Some("en"), &rules),
            Some(Command::StopListening)
        );
        // Language filter matches region subtag when rule only specifies base code.
        assert_eq!(
            parse_with_options("wrap up?", Some("en-GB"), &rules),
            Some(Command::StopListening)
        );
        // Language filter blocks non-matching active languages and auto/None.
        assert_eq!(parse_with_options("wrap up", Some("fr"), &rules), None);
        assert_eq!(parse_with_options("wrap up", None, &rules), None);
        assert_eq!(parse_with_options("wrap up", Some("auto"), &rules), None);

        // Unfiltered custom rule matches any active language.
        assert_eq!(
            parse_with_options("Mode   Français!", Some("ja"), &rules),
            Some(Command::SwitchLanguage(Some("fr".into())))
        );

        // Custom rule takes precedence over built-in commands for matching locale.
        assert_eq!(
            parse_with_options("new line", Some("en-us"), &rules),
            Some(Command::StopListening)
        );
        // Non-matching region subtag does not trigger en-US custom rule; falls back to built-in.
        assert_eq!(
            parse_with_options("new line", Some("en-GB"), &rules),
            Some(Command::NewLine)
        );

        // "auto" filter matches None and "auto".
        assert_eq!(
            parse_with_options("All done.", None, &rules),
            Some(Command::SwitchLanguage(None))
        );
        assert_eq!(
            parse_with_options("All done.", Some("auto"), &rules),
            Some(Command::SwitchLanguage(None))
        );
        assert_eq!(parse_with_options("All done.", Some("en"), &rules), None);

        // Partial utterances never trigger custom rules.
        assert_eq!(
            parse_with_options("let's wrap up the meeting", Some("en"), &rules),
            None
        );
    }

    #[test]
    fn parse_with_intent_gates_destructive_commands_and_supports_natural_phrasing() {
        use crate::intent::{
            ConfidenceGate, IntentClassifier, IntentPrediction, IntentRisk, IntentSource,
            LexicalIntentClassifier, RiskPolicy, Verdict,
        };

        let clf = LexicalIntentClassifier::default();
        let gate = ConfidenceGate::default();

        // Exact safe command acts immediately.
        let safe_exact = parse_with_intent("New line.", Some("en"), &[], Some(&clf), &gate)
            .expect("expected exact command");
        assert_eq!(safe_exact.command, Command::NewLine);
        assert_eq!(safe_exact.verdict, Verdict::Act);
        assert_eq!(safe_exact.risk, IntentRisk::Safe);
        assert_eq!(safe_exact.source, IntentSource::Exact);

        // Exact destructive commands NEVER auto-act — even at confidence 1.0!
        for phrase in ["Send!", "Delete that.", "Undo."] {
            let dec = parse_with_intent(phrase, Some("en"), &[], Some(&clf), &gate)
                .unwrap_or_else(|| panic!("expected decision for {phrase:?}"));
            assert_eq!(dec.confidence, 1.0);
            assert_eq!(dec.risk, IntentRisk::Destructive);
            assert_eq!(dec.verdict, Verdict::Confirm);
            assert_eq!(dec.source, IntentSource::Exact);
        }

        // Natural phrasing works when classifier is supplied, still gating destructive actions.
        let natural_send =
            parse_with_intent("Please send this.", Some("en"), &[], Some(&clf), &gate)
                .expect("expected natural send");
        assert_eq!(natural_send.command, Command::Send);
        assert_eq!(natural_send.verdict, Verdict::Confirm);
        assert_eq!(natural_send.risk, IntentRisk::Destructive);
        assert_eq!(natural_send.source, IntentSource::Lexical);

        let natural_para =
            parse_with_intent("Start a new paragraph.", Some("en"), &[], Some(&clf), &gate)
                .expect("expected natural paragraph");
        assert_eq!(natural_para.command, Command::NewParagraph);
        assert_eq!(natural_para.verdict, Verdict::Act);
        assert_eq!(natural_para.risk, IntentRisk::Safe);
        assert_eq!(natural_para.source, IntentSource::Lexical);

        // Without a classifier, natural phrasing is not classified, while exact destructive
        // commands still remain confirmation-gated.
        assert_eq!(parse_with_intent("Please send this.", Some("en"), &[], None, &gate), None);
        let exact_send_no_clf =
            parse_with_intent("Send!", Some("en"), &[], None, &gate).expect("expected exact send");
        assert_eq!(exact_send_no_clf.verdict, Verdict::Confirm);

        // Long dictation is never classified even with a permissive custom classifier.
        struct AlwaysSend;
        impl IntentClassifier for AlwaysSend {
            fn classify(&self, _: &str, _: Option<&str>) -> Option<IntentPrediction> {
                Some(IntentPrediction {
                    command: Command::Send,
                    confidence: 1.0,
                    source: IntentSource::Onnx,
                })
            }
        }
        assert_eq!(
            parse_with_intent(
                "Add a new line and then type best regards to the entire team.",
                Some("en"),
                &[],
                Some(&AlwaysSend),
                &gate,
            ),
            None
        );

        // Low-confidence predictions produce Verdict::Drop.
        struct LowConf;
        impl IntentClassifier for LowConf {
            fn classify(&self, _: &str, _: Option<&str>) -> Option<IntentPrediction> {
                Some(IntentPrediction {
                    command: Command::NewLine,
                    confidence: 0.30,
                    source: IntentSource::Onnx,
                })
            }
        }
        let dropped = parse_with_intent("go down", Some("en"), &[], Some(&LowConf), &gate)
            .expect("expected dropped decision");
        assert_eq!(dropped.verdict, Verdict::Drop);
        assert!(dropped.is_drop());

        // Policy opting Undo into Safe allows exact Undo to Act, while Send/DeleteThat stay Confirm.
        let relaxed = ConfidenceGate::new(
            Default::default(),
            RiskPolicy { undo_is_destructive: false },
        );
        let undo_dec =
            parse_with_intent("Undo.", Some("en"), &[], Some(&clf), &relaxed).unwrap();
        assert_eq!(undo_dec.verdict, Verdict::Act);
        let del_dec =
            parse_with_intent("Erase that last sentence.", Some("en"), &[], Some(&clf), &relaxed)
                .unwrap();
        assert_eq!(del_dec.verdict, Verdict::Confirm);
    }
}
