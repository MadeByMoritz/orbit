// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The categories of the sidebar and the searchable settings on each page.
//!
//! The labels of the form rows come from [`SETTINGS`], so the search finds
//! exactly the words that are on screen.

use orbit_i18n::{mark, tr};

/// One page of the application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    Appearance,
    Panel,
    Keyboard,
    Display,
    Users,
    Sound,
    Network,
    Bluetooth,
    Sharing,
    Mouse,
    Accessibility,
    DateTime,
    Power,
    Notifications,
    Privacy,
    Security,
    Search,
    Storage,
    Printers,
    DefaultApps,
    Startup,
    Updates,
    Zenit,
    About,
}

impl Category {
    pub const ALL: [Category; 24] = [
        Category::Appearance,
        Category::Panel,
        Category::Keyboard,
        Category::Display,
        Category::Users,
        Category::Sound,
        Category::Network,
        Category::Bluetooth,
        Category::Sharing,
        Category::Mouse,
        Category::Accessibility,
        Category::DateTime,
        Category::Power,
        Category::Notifications,
        Category::Privacy,
        Category::Security,
        Category::Search,
        Category::Storage,
        Category::Printers,
        Category::DefaultApps,
        Category::Startup,
        Category::Updates,
        Category::Zenit,
        Category::About,
    ];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&c| c == self).unwrap_or(0)
    }

    /// The name in the current language.
    pub fn title(self) -> &'static str {
        match self {
            Category::Appearance => tr("Aussehen und Hintergrund"),
            Category::Panel => tr("Leiste und Uhr"),
            Category::Keyboard => tr("Tastatur und Tastenkürzel"),
            Category::Display => tr("Anzeige"),
            Category::Users => tr("Benutzer"),
            Category::Sound => tr("Ton"),
            Category::Network => tr("Netzwerk und WLAN"),
            Category::Bluetooth => tr("Bluetooth"),
            Category::Sharing => tr("Freigaben"),
            Category::Mouse => tr("Maus und Touchpad"),
            Category::Accessibility => tr("Barrierefreiheit"),
            Category::DateTime => tr("Datum, Zeit und Sprache"),
            Category::Power => tr("Energie"),
            Category::Notifications => tr("Benachrichtigungen"),
            Category::Privacy => tr("Datenschutz"),
            Category::Security => tr("Gerätesicherheit"),
            Category::Search => tr("Suche"),
            Category::Storage => tr("Speicher"),
            Category::Printers => tr("Drucker"),
            Category::DefaultApps => tr("Standardprogramme"),
            Category::Startup => tr("Autostart"),
            Category::Updates => tr("Aktualisierung"),
            Category::Zenit => tr("Treiber und Firmware"),
            Category::About => tr("Über PinkStarOS"),
        }
    }

    /// One line under the page heading.
    pub fn description(self) -> &'static str {
        match self {
            Category::Appearance => tr("Hintergrund, Akzentfarbe, Schriftgröße und Animationen."),
            Category::Panel => tr("Bestandteile der Leiste und Darstellung der Uhr."),
            Category::Keyboard => tr("Belegungen, Tastenwiederholung und Tastenkürzel."),
            Category::Display => tr("Anordnung, Auflösung und Skalierung der Bildschirme."),
            Category::Users => tr("Bild, Name und Passwort des Benutzerkontos."),
            Category::Sound => tr("Geräte, Lautstärke und laufende Wiedergaben."),
            Category::Network => tr("WLAN, kabelgebundene Verbindungen, VPN und Flugmodus."),
            Category::Bluetooth => tr("Geräte suchen, koppeln und verbinden."),
            Category::Sharing => tr("Was andere Rechner im Netzwerk hier dürfen."),
            Category::Mouse => tr("Zeigergeschwindigkeit, Scrollrichtung und Tippen."),
            Category::Accessibility => tr("Textgröße, Zeigergröße, Bewegung und Tippen."),
            Category::DateTime => tr("Uhrzeit, Zeitzone, Sprache und Formate."),
            Category::Power => tr("Akku, Energieprofil, Sperren und Bildschirm."),
            Category::Notifications => tr("Nicht stören, Anzeigedauer und Programme."),
            Category::Privacy => tr("Verlauf und was Programme dürfen."),
            Category::Security => tr("Geprüfter Start und Geräte an Thunderbolt."),
            Category::Search => tr("Was die Suche im Startmenü findet."),
            Category::Storage => tr("Platz auf den Laufwerken und was ihn belegt."),
            Category::Printers => tr("Drucker einrichten, Aufträge ansehen und abbrechen."),
            Category::DefaultApps => tr("Programme, die Dateien und Adressen öffnen."),
            Category::Startup => tr("Programme, die beim Anmelden starten."),
            Category::Updates => {
                tr("Neue Versionen von PinkStarOS und Debian suchen und einspielen.")
            }
            Category::Zenit => tr("Zenit prüft Hardware und installiert passende Pakete."),
            Category::About => tr("System, Version, Hardware und Lizenzen."),
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Category::Appearance => "preferences-desktop-wallpaper",
            Category::Panel => "preferences-desktop",
            Category::Keyboard => "preferences-desktop-keyboard",
            Category::Display => "preferences-desktop-display",
            Category::Users => "system-users",
            Category::Sound => "preferences-desktop-sound",
            Category::Network => "preferences-system-network",
            Category::Bluetooth => "preferences-bluetooth",
            Category::Sharing => "network-workgroup",
            Category::Mouse => "preferences-desktop-mouse",
            Category::Accessibility => "preferences-desktop-accessibility",
            Category::DateTime => "preferences-system-time",
            Category::Power => "preferences-system-power",
            Category::Notifications => "preferences-system-notifications",
            Category::Privacy => "security-high",
            Category::Security => "system-lock-screen",
            Category::Search => "system-search",
            Category::Storage => "drive-harddisk",
            Category::Printers => "printer",
            Category::DefaultApps => "preferences-desktop-default-applications",
            Category::Startup => "media-playback-start",
            Category::Updates => "system-software-update",
            Category::Zenit => "preferences-system",
            Category::About => "help-about",
        }
    }

    /// Name on the command line.
    pub fn slug(self) -> &'static str {
        match self {
            Category::Appearance => "aussehen",
            Category::Panel => "leiste",
            Category::Keyboard => "tastatur",
            Category::Display => "anzeige",
            Category::Users => "benutzer",
            Category::Sound => "ton",
            Category::Network => "netzwerk",
            Category::Bluetooth => "bluetooth",
            Category::Sharing => "freigaben",
            Category::Mouse => "maus",
            Category::Accessibility => "barrierefreiheit",
            Category::DateTime => "zeit",
            Category::Power => "energie",
            Category::Notifications => "benachrichtigungen",
            Category::Privacy => "datenschutz",
            Category::Security => "sicherheit",
            Category::Search => "suche",
            Category::Storage => "speicher",
            Category::Printers => "drucker",
            Category::DefaultApps => "standardprogramme",
            Category::Startup => "autostart",
            Category::Updates => "aktualisierung",
            Category::Zenit => "zenit",
            Category::About => "ueber",
        }
    }

    /// English aliases, so `.desktop` actions and scripts can use either.
    fn alias(self) -> &'static str {
        match self {
            Category::Appearance => "appearance",
            Category::Panel => "panel",
            Category::Keyboard => "keyboard",
            Category::Display => "display",
            Category::Users => "users",
            Category::Sound => "sound",
            Category::Network => "network",
            Category::Bluetooth => "bt",
            Category::Sharing => "sharing",
            Category::Mouse => "mouse",
            Category::Accessibility => "accessibility",
            Category::DateTime => "datetime",
            Category::Power => "power",
            Category::Notifications => "notifications",
            Category::Privacy => "privacy",
            Category::Security => "security",
            Category::Search => "search",
            Category::Storage => "storage",
            Category::Printers => "printers",
            Category::DefaultApps => "default-apps",
            Category::Startup => "startup",
            Category::Updates => "updates",
            Category::Zenit => "drivers",
            Category::About => "about",
        }
    }

    pub fn from_arg(s: &str) -> Option<Category> {
        let s = s.trim().to_lowercase();
        Self::ALL
            .into_iter()
            .find(|c| c.slug() == s || c.alias() == s || fold(c.title()) == fold(&s))
    }

    /// Extra words the category is found by.
    fn keywords(self) -> &'static str {
        match self {
            Category::Appearance => tr("design thema farbe hintergrund bild erscheinungsbild"),
            Category::Panel => tr("taskleiste uhr leiste"),
            Category::Keyboard => tr("tasten layout kürzel tastenkombination"),
            Category::Display => tr("monitor bildschirm auflösung skalierung"),
            Category::Users => tr("konto avatar passwort name"),
            Category::Sound => tr("audio lautstärke lautsprecher mikrofon"),
            Category::Network => tr("wlan wifi internet ethernet lan flugmodus vpn"),
            Category::Bluetooth => tr("kopfhörer headset funk"),
            Category::Sharing => tr("teilen freigeben samba smb ssh netzwerk fernanmeldung server"),
            Category::Mouse => tr("zeiger touchpad scrollen"),
            Category::Accessibility => {
                tr("bedienungshilfen sehen schrift kontrast zeiger tastatur")
            }
            Category::DateTime => tr("uhr zeitzone ntp datum sprache region format"),
            Category::Power => tr("akku batterie energiesparen bildschirmschoner"),
            Category::Notifications => tr("meldungen nicht stören"),
            Category::Privacy => tr("berechtigungen kamera mikrofon verlauf privat"),
            Category::Security => tr("sicherheit schutz uefi secure boot thunderbolt usb4"),
            Category::Search => tr("suchen finden startmenü index suchorte suchanbieter"),
            Category::Storage => tr("festplatte speicherplatz aufräumen papierkorb voll"),
            Category::Printers => tr("drucken papier tinte toner warteschlange"),
            Category::DefaultApps => tr("browser mail standard öffnen mit standardanwendungen"),
            Category::Startup => tr("starten anmelden hochfahren login"),
            Category::Updates => {
                tr("update aktualisierung upgrade pinkpkg pakete neue version sicherheit")
            }
            Category::Zenit => tr("zenit treiber firmware hardware module wiederherstellung"),
            Category::About => tr("system version hardware info lizenz"),
        }
    }
}

/// A single searchable setting: a row on a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Setting {
    /// Stable name the page uses to register the row's control.
    pub key: &'static str,
    pub category: Category,
    /// The row label on screen, in German; shown through `tr`.
    pub label: &'static str,
    /// Further words that find it.
    pub keywords: &'static str,
}

macro_rules! settings {
    ($($key:literal, $cat:ident, $label:expr, $kw:expr;)*) => {
        &[$(Setting { key: $key, category: Category::$cat, label: $label, keywords: $kw },)*]
    };
}

pub const SETTINGS: &[Setting] = settings![
    "bg.mode", Appearance, mark("Füllung"), mark("hintergrund bild farbe verlauf einfarbig");
    "bg.rotate", Appearance, mark("Motivwechsel"), mark("wechseln rotation anmeldung login");
    "bg.neutral", Appearance, mark("Beim Übertragen"), mark("beamer fernseher display datenschutz präsentation neutral");
    "bg.images", Appearance, mark("Hintergrundbild"), mark("motiv bild");
    "bg.custom", Appearance, mark("Eigenes Bild"), mark("datei pfad foto");
    "bg.fit", Appearance, mark("Anpassung"), mark("füllen einpassen strecken kacheln");
    "bg.color", Appearance, mark("Hintergrundfarbe"), mark("farbe einfarbig");
    "bg.color2", Appearance, mark("Verlaufsfarbe"), mark("verlauf unten zweite farbe");
    "look.theme", Appearance, mark("Flächen"), mark("theme design dunkel schwarz oled klassisch graphit black");
    "look.accent", Appearance, mark("Akzentfarbe"), mark("farbe pink auswahl fokus");
    "look.animations", Appearance, mark("Animationen"), mark("bewegung übergänge effekte");
    "look.font_scale", Appearance, mark("Schriftgröße"), mark("schrift text größe skalierung");
    "look.preview", Appearance, mark("Vorschau"), mark("fenster titelleiste");
    "panel.scale", Panel, mark("Skalierung der Leiste"), mark("zoom");
    "panel.position", Panel, mark("Position"), mark("oben unten rand verschieben taskleiste");
    "panel.hide", Panel, mark("Automatisch ausblenden"), mark("verstecken verschwinden oled platz");
    "panel.search", Panel, mark("Suchfeld"), mark("suche leiste");
    "panel.desktops", Panel, mark("Desktop-Umschalter"), mark("arbeitsflächen wechseln leiste");
    "desktops.count", Panel, mark("Anzahl der Desktops"), mark("arbeitsflächen virtuelle multitasking");
    "panel.titles", Panel, mark("Fenstertitel"), mark("fensterliste symbole titel");
    "panel.battery", Panel, mark("Akkustand in Prozent"), mark("batterie ladung anzeigen");
    "clock.24h", Panel, mark("24-Stunden-Format"), mark("uhr am pm");
    "clock.seconds", Panel, mark("Sekunden anzeigen"), mark("uhr");
    "clock.date", Panel, mark("Datum anzeigen"), mark("uhr kalender");
    "kb.remap", Keyboard, mark("Eigene Tastenbelegung"), mark("AltGr F13 JIS");
    "kb.layouts", Keyboard, mark("Belegungen"), mark("layout sprache tastatur");
    "kb.variant", Keyboard, mark("Variante"), mark("layout nodeadkeys");
    "kb.add", Keyboard, mark("Hinzufügen"), mark("belegung layout");
    "kb.per_window", Keyboard, mark("Je Fenster merken"), mark("belegung layout programm einzeln");
    "kb.numlock", Keyboard, mark("Num-Taste beim Start"), mark("numlock ziffernblock nummernblock");
    "kb.delay", Keyboard, mark("Verzögerung"), mark("wiederholung tastenwiederholung");
    "kb.rate", Keyboard, mark("Geschwindigkeit"), mark("wiederholung rate");
    "kb.test", Keyboard, mark("Testfeld"), mark("ausprobieren");
    "kb.switch", Keyboard, mark("Belegung wechseln"), mark("umschalten tasten sprache layout");
    "kb.compose", Keyboard, mark("Compose-Taste"), mark("sonderzeichen akzente zusammensetzen");
    "kb.caps", Keyboard, mark("Feststelltaste"), mark("caps lock strg esc");
    "kb.custom", Keyboard, mark("Eigenes Tastenkürzel"), mark("befehl programm starten hinzufügen");
    "kb.shortcuts", Keyboard, mark("Tastenkürzel"), mark("shortcut kombination super");
    "display.arrangement", Display, mark("Anordnung"), mark("monitore position");
    "display.scale", Display, mark("Skalierung"), mark("zoom dpi hidpi");
    "display.enabled", Display, mark("Eingeschaltet"), mark("aus ausschalten deaktivieren");
    "display.mirror", Display, mark("Inhalt"), mark("spiegeln duplizieren klonen beamer");
    "display.mode", Display, mark("Auflösung"), mark("modus pixel");
    "display.refresh", Display, mark("Bildwiederholrate"), mark("hertz hz");
    "display.auto_rotate", Display, mark("Automatisch drehen"), mark("lagesensor drehsperre tablet");
    "display.rotation", Display, mark("Ausrichtung"), mark("drehen hochformat querformat rotation kopf pivot");
    "display.primary", Display, mark("Hauptbildschirm"), mark("primär leiste taskleiste monitor");
    "display.profile", Display, mark("Farbprofil"), mark("icc icm kalibrieren farben farbraum srgb p3");
    "display.hdr", Display, mark("HDR"), mark("hoher kontrast dynamik 10 bit helligkeit");
    "display.white", Display, mark("Helligkeit von Weiß"), mark("hdr sdr nits candela");
    "night.mode", Display, mark("Wärmere Farben"), mark("nachtmodus blaulicht blaufilter augen abend nightlight");
    "night.times", Display, mark("Zeitraum"), mark("nachtmodus uhrzeit zeitplan abend");
    "night.warmth", Display, mark("Stärke"), mark("nachtmodus farbtemperatur kelvin warm");
    "user.avatar", Users, mark("Benutzerbild"), mark("avatar foto bild");
    "user.name", Users, mark("Vollständiger Name"), mark("realname anzeigename");
    "user.password", Users, mark("Passwort ändern"), mark("kennwort");
    "user.finger", Users, mark("Fingerabdruck"), mark("sensor fprintd biometrie entsperren touch id");
    "user.accounts", Users, mark("Alle Konten"), mark("benutzer liste konten");
    "user.autologin", Users, mark("Automatisch anmelden"), mark("ohne passwort autologin einschalten");
    "user.create", Users, mark("Neues Konto"), mark("benutzer hinzufügen anlegen familie gast");
    "sound.output", Sound, mark("Ausgabegerät"), mark("lautsprecher kopfhörer");
    "sound.output_volume", Sound, mark("Lautstärke"), mark("laut leise");
    "sound.output_port", Sound, mark("Anschluss"), mark("kopfhörer lautsprecher buchse hdmi");
    "sound.profile", Sound, mark("Betriebsart"), mark("stereo surround profil hdmi bluetooth");
    "sound.balance", Sound, mark("Balance"), mark("links rechts");
    "sound.test", Sound, mark("Testton"), mark("lautsprecher prüfen links rechts");
    "sound.notify", Sound, mark("Ton bei Meldungen"), mark("benachrichtigung klang geräusch stumm");
    "sound.bell", Sound, mark("Signalton"), mark("glocke piepen terminal fehler warnton");
    "sound.level", Sound, mark("Lautstärke ändern"), mark("systemtöne klang geräte hörprobe");
    "sound.screenshot", Sound, mark("Bildschirmfoto aufgenommen"), mark("systemtöne klang starsnip auslöser hörprobe");
    "sound.login", Sound, mark("Nach dem Anmelden"), mark("systemtöne klang start willkommen hörprobe");
    "sound.usb_in", Sound, mark("USB angeschlossen"), mark("systemtöne klang geräte hörprobe");
    "sound.usb_out", Sound, mark("USB entfernt"), mark("systemtöne klang geräte hörprobe");
    "sound.bt_in", Sound, mark("Bluetooth verbunden"), mark("systemtöne klang geräte hörprobe");
    "sound.bt_out", Sound, mark("Bluetooth getrennt"), mark("systemtöne klang geräte hörprobe");
    "sound.ac_in", Sound, mark("Netzteil angeschlossen"), mark("systemtöne klang geräte hörprobe");
    "sound.ac_out", Sound, mark("Netzteil entfernt"), mark("systemtöne klang geräte hörprobe");
    "sound.tones", Sound, mark("Lautstärke der Töne"), mark("meldungen glocke leise laut");
    "sound.input", Sound, mark("Eingabegerät"), mark("mikrofon");
    "sound.input_volume", Sound, mark("Eingangspegel"), mark("mikrofon empfindlichkeit");
    "sound.input_port", Sound, mark("Anschluss"), mark("mikrofon headset buchse");
    "sound.listen", Sound, mark("Mikrofon prüfen"), mark("pegel lautstärke testen");
    "sound.streams", Sound, mark("Programme"), mark("wiedergabe streams anwendungen");
    "net.airplane", Network, mark("Flugmodus"), mark("funk aus");
    "net.wifi", Network, mark("WLAN"), mark("wifi drahtlos");
    "net.networks", Network, mark("Netzwerke"), mark("wlan ssid verbinden");
    "net.hidden", Network, mark("Verstecktes Netzwerk"), mark("unsichtbar ssid wlan verbinden");
    "net.hotspot", Network, mark("Hotspot"), mark("internet teilen wlan zugangspunkt tethering");
    "net.share", Network, mark("WLAN teilen"), mark("qr code handy passwort");
    "net.wired", Network, mark("Kabelgebunden"), mark("ethernet lan");
    "net.edit", Network, mark("Verbindung"), mark("bearbeiten einrichten profil");
    "net.addresses", Network, mark("Adressen"), mark("feste ip statisch dhcp gateway");
    "net.own_dns", Network, mark("Eigene DNS-Server"), mark("nameserver nur diese verbindung");
    "net.behaviour", Network, mark("Verhalten"), mark("getaktet automatisch verbinden daten sparen");
    "net.dns", Network, mark("DNS-Server"), mark("nameserver dns over tls moritzlabs");
    "net.proxy", Network, mark("Proxy"), mark("server schule firma pac socks http");
    "net.vpn", Network, mark("VPN"), mark("tunnel wireguard");
    "net.vpn_import", Network, mark("VPN hinzufügen"), mark("wireguard openvpn importieren datei");
    "net.details", Network, mark("Verbindungsdetails"), mark("ip adresse gateway dns");
    "bt.power", Bluetooth, mark("Bluetooth"), mark("funk");
    "bt.devices", Bluetooth, mark("Geräte"), mark("koppeln verbinden headset");
    "bt.receive", Bluetooth, mark("Dateien annehmen"), mark("empfangen obex senden übertragen");
    "mouse.speed", Mouse, mark("Zeigergeschwindigkeit"), mark("maus beschleunigung");
    "mouse.acceleration", Mouse, mark("Beschleunigung"), mark("maus flach linear spiele präzision");
    "mouse.wheel", Mouse, mark("Mausrad"), mark("scrollen geschwindigkeit zeilen");
    "mouse.natural", Mouse, mark("Mausrad umkehren"), mark("scrollrichtung natürlich scrollen");
    "mouse.left_handed", Mouse, mark("Für Linkshänder"), mark("tasten tauschen links rechts primäre taste");
    "mouse.middle", Mouse, mark("Mittlere Taste"), mark("mittelklick beide tasten");
    "mouse.double_click", Mouse, mark("Doppelklick"), mark("geschwindigkeit klicken zeit");
    "touchpad.enabled", Mouse, mark("Touchpad"), mark("touchfeld abschalten ausschalten maus angeschlossen");
    "touchpad.speed", Mouse, mark("Zeiger am Touchpad"), mark("geschwindigkeit touchfeld beschleunigung");
    "mouse.tap", Mouse, mark("Tippen zum Klicken"), mark("touchpad klicken");
    "touchpad.tap_drag", Mouse, mark("Antippen und ziehen"), mark("touchpad verschieben");
    "touchpad.drag_lock", Mouse, mark("Ziehen festhalten"), mark("touchpad absetzen verschieben");
    "touchpad.click", Mouse, mark("Beim Drücken"), mark("touchpad rechtsklick taste fläche finger");
    "touchpad.typing", Mouse, mark("Beim Tippen ruhen"), mark("touchpad handballen schreiben abschalten");
    "mouse.touchpad_scroll", Mouse, mark("Scrollen mit zwei Fingern"), mark("touchpad touchfeld scrollrichtung natürlich umkehren windows");
    "touchpad.scroll_speed", Mouse, mark("Scrolltempo"), mark("touchpad geschwindigkeit");
    "touchpad.edge", Mouse, mark("Scrollen am rechten Rand"), mark("touchpad randscrollen ein finger");
    "touchpad.circle", Mouse, mark("Scrollen im Kreis"), mark("touchpad rund panasonic lets note rad drehen rand");
    "gesture.3l", Mouse, mark("3 Finger nach links"), mark("wischen geste touchpad");
    "gesture.3r", Mouse, mark("3 Finger nach rechts"), mark("wischen geste touchpad");
    "gesture.3u", Mouse, mark("3 Finger nach oben"), mark("wischen geste touchpad");
    "gesture.3d", Mouse, mark("3 Finger nach unten"), mark("wischen geste touchpad");
    "corner.tl", Mouse, mark("Oben links"), mark("aktive ecken bildschirmecke");
    "corner.tr", Mouse, mark("Oben rechts"), mark("aktive ecken bildschirmecke");
    "corner.bl", Mouse, mark("Unten links"), mark("aktive ecken bildschirmecke");
    "corner.br", Mouse, mark("Unten rechts"), mark("aktive ecken bildschirmecke");
    "mouse.test", Mouse, mark("Testfeld"), mark("ausprobieren klick doppelklick");
    "mouse.cursor_size", Mouse, mark("Zeigergröße"), mark("mauszeiger cursor größe");
    "a11y.font", Accessibility, mark("Textgröße"), mark("schrift größer lesen");
    "a11y.cursor", Accessibility, mark("Zeigergröße"), mark("mauszeiger cursor größe");
    "a11y.contrast", Accessibility, mark("Hoher Kontrast"), mark("schwarz weiß lesbar sehbehindert");
    "a11y.zoom", Accessibility, mark("Lupe"), mark("vergrößern zoom bildschirmlupe");
    "a11y.filter", Accessibility, mark("Farbfilter"), mark("farbenblind rot grün graustufen invertieren umkehren");
    "a11y.reader", Accessibility, mark("Bildschirm vorlesen"), mark("screenreader orca blind sprachausgabe");
    "a11y.flash", Accessibility, mark("Aufblitzen statt Ton"), mark("gehörlos taub blinken visuell");
    "a11y.sticky", Accessibility, mark("Einrasttasten"), mark("strg umschalt alt einhändig sticky");
    "a11y.slow", Accessibility, mark("Anschlagverzögerung"), mark("langsame tasten halten zittern");
    "a11y.bounce", Accessibility, mark("Doppelte Anschläge"), mark("prellen zittern bounce");
    "a11y.osk", Accessibility, mark("Bildschirmtastatur"), mark("touch tippen virtuell");
    "a11y.mousekeys", Accessibility, mark("Tastaturmaus"), mark("ziffernblock zeiger bewegen nummernblock");
    "a11y.motion", Accessibility, mark("Bewegung reduzieren"), mark("animationen aus ruhig");
    "a11y.repeat", Accessibility, mark("Tastenwiederholung"), mark("taste halten wiederholen");
    "time.now", DateTime, mark("Aktuelle Zeit"), mark("uhrzeit datum");
    "time.zone", DateTime, mark("Zeitzone"), mark("region ort");
    "time.zone_auto", DateTime, mark("Nach dem Standort"), mark("zeitzone automatisch reise geoclue ortung");
    "time.ntp", DateTime, mark("Automatisch stellen"), mark("ntp zeitabgleich internet");
    "time.set", DateTime, mark("Von Hand stellen"), mark("uhrzeit datum ändern");
    "time.week", DateTime, mark("Woche beginnt am"), mark("kalender wochenanfang montag sonntag");
    "time.24h", DateTime, mark("24-Stunden-Format"), mark("uhr am pm");
    "locale.language", DateTime, mark("Sprache"), mark("deutsch englisch language");
    "locale.formats", DateTime, mark("Formate"), mark("region datum zahlen währung einheiten");
    "power.battery", Power, mark("Akku"), mark("batterie ladung");
    "power.saver", Power, mark("Energiesparen unter"), mark("akku automatisch schwelle ladestand");
    "power.history", Power, mark("Akkuverlauf"), mark("ladung letzte 24 stunden upower");
    "power.profile", Power, mark("Energieprofil"), mark("leistung energiesparen ausgewogen");
    "power.lock", Power, mark("Sperren nach"), mark("bildschirmsperre leerlauf");
    "power.screen_off", Power, mark("Bildschirm aus nach"), mark("abschalten leerlauf");
    "power.lock_sleep", Power, mark("Vor dem Ruhezustand"), mark("sperren zuklappen bereitschaft");
    "power.suspend_battery", Power, mark("Im Akkubetrieb nach"), mark("bereitschaft schlafen automatisch standby");
    "power.suspend_mains", Power, mark("Am Netzteil nach"), mark("bereitschaft schlafen automatisch standby");
    "power.lid", Power, mark("Beim Zuklappen"), mark("deckel laptop");
    "power.lid_mains", Power, mark("Zuklappen am Netzteil"), mark("deckel laptop");
    "power.power_key", Power, mark("Ein/Aus-Taste"), mark("netzschalter power");
    "power.devices", Power, mark("Geräte"), mark("maus tastatur kopfhörer headset akku batterie");
    "privacy.clipboard", Privacy, mark("Zwischenablage"), mark("kopieren verlauf super v einfügen");
    "privacy.recent", Privacy, mark("Zuletzt geöffnet"), mark("dateien verlauf liste leeren");
    "privacy.apps", Privacy, mark("Berechtigungen"), mark("kamera mikrofon standort erlauben verbieten");
    "security.boot", Security, mark("Secure Boot"), mark("uefi bios sicherer start signatur mokutil");
    "security.guard", Security, mark("Schutz"), mark("thunderbolt usb4 dma iommu speicher");
    "security.thunderbolt", Security, mark("Geräte"), mark("thunderbolt usb4 dock egpu bolt erlauben freigeben");
    "share.ssh", Sharing, mark("Anmelden mit SSH"), mark("fernanmeldung fernzugriff terminal server openssh");
    "share.files", Sharing, mark("Ordner freigeben"), mark("samba smb windows dateifreigabe teilen");
    "share.folders", Sharing, mark("Freigegebene Ordner"), mark("samba dateifreigabe verzeichnis teilen");
    "share.password", Sharing, mark("Passwort"), mark("samba freigabe zugang");
    "search.settings", Search, mark("Einstellungen finden"), mark("startmenü suchanbieter");
    "search.files", Search, mark("Dateien finden"), mark("startmenü dateisuche dokumente suchanbieter");
    "search.folders", Search, mark("Durchsuchte Ordner"), mark("suchorte verzeichnis ort hinzufügen");
    "storage.drives", Storage, mark("Laufwerke"), mark("festplatte ssd frei belegt platz");
    "storage.home", Storage, mark("Belegt von"), mark("ordner größe downloads bilder");
    "storage.trash", Storage, mark("Papierkorb"), mark("leeren löschen aufräumen");
    "storage.previews", Storage, mark("Vorschaubilder"), mark("thumbnails cache aufräumen");
    "notify.dnd", Notifications, mark("Nicht stören"), mark("stumm ruhe");
    "notify.timeout", Notifications, mark("Anzeigedauer"), mark("sekunden dauer");
    "notify.quiet", Notifications, mark("Ruhezeit"), mark("nacht stumm nicht stören zeitplan uhrzeit");
    "notify.lock", Notifications, mark("Auf dem Sperrbildschirm"), mark("gesperrt anzeigen privat");
    "notify.apps", Notifications, mark("Programme"), mark("pro programm anwendung");
    "apps.browser", DefaultApps, mark("Webbrowser"), mark("internet http");
    "apps.mail", DefaultApps, mark("E-Mail"), mark("mailto post");
    "apps.files", DefaultApps, mark("Dateimanager"), mark("ordner");
    "apps.editor", DefaultApps, mark("Texteditor"), mark("text");
    "apps.images", DefaultApps, mark("Bildbetrachter"), mark("foto bilder");
    "apps.music", DefaultApps, mark("Musik"), mark("audio");
    "apps.video", DefaultApps, mark("Videos"), mark("film video");
    "apps.terminal", DefaultApps, mark("Terminal"), mark("konsole shell");
    "apps.types", DefaultApps, mark("Programm"), mark("dateitypen endung öffnen mit zuordnung mime");
    "drives.automount", DefaultApps, mark("Automatisch einbinden"), mark("usb stick festplatte laufwerk speicherkarte");
    "drives.disk", DefaultApps, mark("USB-Laufwerke"), mark("wechselmedien einstecken automatische wiedergabe öffnen fragen ignorieren");
    "drives.card", DefaultApps, mark("Speicherkarten"), mark("wechselmedien einstecken automatische wiedergabe sd karte");
    "drives.disc", DefaultApps, mark("CD, DVD und Blu-ray"), mark("wechselmedien einlegen automatische wiedergabe");
    "drives.phone", DefaultApps, mark("Handys und Kameras"), mark("wechselmedien android mtp einstecken");
    "print.printers", Printers, mark("Eingerichtet"), mark("drucker standard testseite anhalten");
    "print.jobs", Printers, mark("Aufträge"), mark("warteschlange drucken abbrechen dokument");
    "print.add", Printers, mark("Suchen"), mark("neuer drucker finden airprint usb netzwerk");
    "print.address", Printers, mark("Adresse"), mark("ip ipp drucker von hand");
    "startup.list", Startup, mark("Programme"), mark("anmelden login starten abschalten");
    "startup.program", Startup, mark("Programm"), mark("hinzufügen anmelden starten");
    "startup.command", Startup, mark("Befehl"), mark("hinzufügen skript anmelden starten");
    "updates.state", Updates, mark("Stand"), mark("update aktualisieren neue version suchen pinkpkg");
    "updates.list", Updates, mark("Was neu ist"), mark("pakete versionen debian");
    "updates.how", Updates, mark("So läuft ein Update"), mark("wiederherstellungspunkt sanctuary terminal");
    "zenit.scan", Zenit, mark("Hardwareprüfung"), mark("treiber firmware zenit");
    "zenit.bios", Zenit, mark("BIOS und UEFI"), mark("bios uefi firmware fwupd lvfs update");
    "zenit.history", Zenit, mark("Prüfverlauf"), mark("zenit automatische prüfung protokoll diagnose kopieren");
    "zenit.auto", Zenit, mark("Automatische Installation"), mark("pakete automatisch installieren");
    "zenit.restore", Zenit, mark("Wiederherstellung"), mark("installation rückgängig machen");
    "about.name", About, mark("Gerätename"), mark("hostname umbenennen computername");
    "about.orbit", About, mark("Orbit DE-Version"), mark("orbit desktop version");
    "about.system", About, mark("System"), mark("version os");
    "about.hardware", About, mark("Gerät"), mark("hardware prozessor speicher grafik");
    "about.license", About, mark("Lizenz"), mark("mol lizenzen rechtliches");
];

/// The setting registered under `key`.
pub fn setting(key: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|s| s.key == key)
}

/// Lower case with umlauts and ß spelled out, so "groesse" finds "Größe".
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        match c {
            'ä' => out.push_str("ae"),
            'ö' => out.push_str("oe"),
            'ü' => out.push_str("ue"),
            'ß' => out.push_str("ss"),
            c => out.push(c),
        }
    }
    out
}

/// One line of the sidebar while searching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Category(Category),
    Setting(&'static Setting),
}

impl Hit {
    pub fn category(self) -> Category {
        match self {
            Hit::Category(c) => c,
            Hit::Setting(s) => s.category,
        }
    }
}

/// How well `words` match the folded query: 3 for a word starting with it,
/// 2 for a hit inside a word, 0 for none.
fn score(query: &str, words: &str) -> u8 {
    let words = fold(words);
    if words
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w.starts_with(query))
    {
        3
    } else if words.contains(query) {
        2
    } else {
        0
    }
}

/// Categories and settings matching `query`, best first. Every hit of a
/// setting is preceded by its category, so the list reads like a tree.
pub fn search(query: &str) -> Vec<Hit> {
    let q = fold(query.trim());
    if q.is_empty() {
        return Category::ALL.into_iter().map(Hit::Category).collect();
    }
    let mut out = Vec::new();
    for c in Category::ALL {
        let own = score(&q, c.title()).max(score(&q, c.keywords()).min(2));
        let mut settings: Vec<(u8, &'static Setting)> = SETTINGS
            .iter()
            .filter(|s| s.category == c)
            .map(|s| {
                (
                    score(&q, tr(s.label)).max(score(&q, tr(s.keywords)).min(2)),
                    s,
                )
            })
            .filter(|(sc, _)| *sc > 0)
            .collect();
        if own == 0 && settings.is_empty() {
            continue;
        }
        settings.sort_by_key(|s| std::cmp::Reverse(s.0));
        out.push(Hit::Category(c));
        out.extend(settings.into_iter().map(|(_, s)| Hit::Setting(s)));
    }
    out
}

/// The best `count` hits for a list without the tree around them, as the
/// start menu shows it.
pub fn best(query: &str, count: usize) -> Vec<Hit> {
    let q = fold(query.trim());
    if q.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<(u8, Hit)> = search(query)
        .into_iter()
        .map(|h| {
            let score = match h {
                Hit::Category(c) => score(&q, c.title()).max(score(&q, c.keywords()).min(2)),
                Hit::Setting(s) => score(&q, tr(s.label)).max(score(&q, tr(s.keywords)).min(2)),
            };
            (score, h)
        })
        // A page also leads the list of its rows without matching itself.
        .filter(|(s, _)| *s > 0)
        .collect();
    hits.sort_by_key(|(s, h)| (std::cmp::Reverse(*s), matches!(h, Hit::Setting(_))));
    hits.into_iter().take(count).map(|(_, h)| h).collect()
}

/// A hit as a line for other programs: what to start the settings with,
/// the icon, the name and the page it is on, with tabs between.
pub fn line(hit: Hit) -> String {
    let page = hit.category();
    let (target, label) = match hit {
        Hit::Category(c) => (c.slug(), c.title()),
        Hit::Setting(s) => (s.key, tr(s.label)),
    };
    format!("{target}\t{}\t{label}\t{}", page.icon(), page.title())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_unique_and_every_category_has_settings() {
        let mut keys: Vec<&str> = SETTINGS.iter().map(|s| s.key).collect();
        keys.sort_unstable();
        let n = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), n);
        for c in Category::ALL {
            assert!(SETTINGS.iter().any(|s| s.category == c), "{c:?}");
        }
    }

    #[test]
    fn arguments_accept_slugs_aliases_and_titles() {
        assert_eq!(Category::from_arg("ton"), Some(Category::Sound));
        assert_eq!(Category::from_arg("Network"), Some(Category::Network));
        assert_eq!(
            Category::from_arg("Datum, Zeit und Sprache"),
            Some(Category::DateTime)
        );
        assert_eq!(Category::from_arg("leiste"), Some(Category::Panel));
        assert_eq!(Category::from_arg("nichts"), None);
        for c in Category::ALL {
            assert_eq!(Category::from_arg(c.slug()), Some(c));
            assert_eq!(Category::ALL[c.index()], c);
        }
    }

    #[test]
    fn folding_spells_out_umlauts() {
        assert_eq!(fold("Größe Übergänge"), "groesse uebergaenge");
    }

    #[test]
    fn empty_query_lists_categories() {
        let hits = search("  ");
        assert_eq!(hits.len(), Category::ALL.len());
        assert!(hits.iter().all(|h| matches!(h, Hit::Category(_))));
    }

    #[test]
    fn finds_settings_under_their_category() {
        let hits = search("sekunden");
        assert_eq!(hits.first(), Some(&Hit::Category(Category::Panel)));
        assert!(hits
            .iter()
            .any(|h| matches!(h, Hit::Setting(s) if s.key == "clock.seconds")));
        let hits = search("groesse");
        assert!(hits
            .iter()
            .any(|h| matches!(h, Hit::Setting(s) if s.key == "look.font_scale")));
    }

    #[test]
    fn keywords_find_categories() {
        let hits = search("wlan");
        assert!(hits.contains(&Hit::Category(Category::Network)));
        assert!(hits.iter().all(|h| h.category() == Category::Network));
    }

    #[test]
    fn word_starts_score_higher_than_inner_hits() {
        assert_eq!(score("zeit", "Aktuelle Zeit"), 3);
        assert_eq!(score("zeit", "Bildschirmzeit"), 2);
        assert_eq!(score("zeit", "Akku"), 0);
    }

    #[test]
    fn the_best_hits_come_without_the_tree() {
        let hits = best("wlan", 4);
        assert_eq!(hits.first(), Some(&Hit::Category(Category::Network)));
        // The page of a row is no hit of its own.
        let hits = best("sekunden", 4);
        assert!(matches!(hits.first(), Some(Hit::Setting(s)) if s.key == "clock.seconds"));
        assert!(best("e", 4).len() == 4);
        assert!(best(" ", 4).is_empty());
        assert_eq!(
            line(Hit::Category(Category::Sound)),
            "ton\tpreferences-desktop-sound\tTon\tTon"
        );
    }
}
