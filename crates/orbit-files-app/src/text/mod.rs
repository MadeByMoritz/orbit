// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Every text the program shows, in one place.
//!
//! The German text is the key of the translation in `i18n/en.toml`.
//! Nothing outside this module and its children [`errors`] and [`format`]
//! spells out a visible word. The functions answer in the language that is
//! set at the moment, so a window only has to ask again.

pub mod errors;
pub mod format;

use std::fmt::Display;

use orbit_i18n::tr;

// --- Program ---

pub fn app_name() -> &'static str {
    tr("Dateimanager")
}
pub fn about_title() -> &'static str {
    tr("Über den Dateimanager")
}
pub fn about_text() -> &'static str {
    tr("Der Dateimanager von PinkStarOS.")
}

// --- Buttons shared by the dialogs ---

pub fn ok() -> &'static str {
    tr("OK")
}
pub fn cancel() -> &'static str {
    tr("Abbrechen")
}
pub fn close() -> &'static str {
    tr("&Schließen")
}

// --- Places and kinds ---

pub fn trash() -> &'static str {
    tr("Papierkorb")
}
pub fn home() -> &'static str {
    tr("Persönlicher Ordner")
}
pub fn filesystem() -> &'static str {
    tr("Dateisystem")
}
pub fn folder() -> &'static str {
    tr("Ordner")
}
pub fn broken_link() -> &'static str {
    tr("Defekte Verknüpfung")
}
pub fn unknown_kind() -> &'static str {
    tr("Unbekannt")
}
pub fn unknown_date() -> &'static str {
    tr("unbekannt")
}
pub fn section_places() -> &'static str {
    tr("Orte")
}
pub fn section_bookmarks() -> &'static str {
    tr("Lesezeichen")
}
pub fn section_drives() -> &'static str {
    tr("Geräte")
}
pub fn mock_stick() -> &'static str {
    tr("USB-Stick")
}
pub fn mock_card() -> &'static str {
    tr("Speicherkarte")
}
pub fn mock_phone() -> &'static str {
    tr("Telefon")
}
pub fn mock_folder() -> &'static str {
    tr("Fotos")
}
pub fn mock_readme() -> &'static str {
    tr("Liesmich.txt")
}
pub fn mock_readme_text() -> &'static str {
    tr("Ein erfundener USB-Stick.\n")
}

// --- Names of file operations, for the progress window and the undo entries ---

pub fn op_copy() -> &'static str {
    tr("Kopieren")
}
pub fn op_move() -> &'static str {
    tr("Verschieben")
}
pub fn op_trash() -> &'static str {
    tr("In den Papierkorb verschieben")
}
pub fn op_delete() -> &'static str {
    tr("Endgültig löschen")
}
pub fn op_restore() -> &'static str {
    tr("Wiederherstellen")
}
pub fn op_empty_trash() -> &'static str {
    tr("Papierkorb leeren")
}
pub fn op_undo() -> &'static str {
    tr("Rückgängig")
}
pub fn op_redo() -> &'static str {
    tr("Wiederholen")
}
pub fn op_rename() -> &'static str {
    tr("Umbenennen")
}
pub fn op_create() -> &'static str {
    tr("Neu erstellen")
}

// --- Checks of a new name ---

pub fn name_empty() -> &'static str {
    tr("Der Name darf nicht leer sein.")
}
pub fn name_slash() -> &'static str {
    tr("Der Name darf keinen Schrägstrich „/“ enthalten.")
}
pub fn name_nul() -> &'static str {
    tr("Der Name darf kein Nullzeichen enthalten.")
}
pub fn name_dots() -> &'static str {
    tr("„.“ und „..“ sind keine erlaubten Namen.")
}
pub fn name_too_long() -> &'static str {
    tr("Der Name ist zu lang.")
}
pub fn name_hidden() -> &'static str {
    tr("Namen mit Punkt am Anfang sind versteckt.")
}
pub fn name_spaces() -> &'static str {
    tr("Der Name beginnt oder endet mit Leerzeichen.")
}
pub fn name_taken() -> &'static str {
    tr("Dieser Name ist bereits vergeben.")
}
pub fn new_folder_name() -> &'static str {
    tr("Neuer Ordner")
}
pub fn new_file_name() -> &'static str {
    tr("Neue Datei")
}

// --- Toolbar, address bar and search bar ---

pub fn address_hint() -> &'static str {
    tr("Ordner oder Adresse")
}
pub fn tip_back() -> &'static str {
    tr("Zurück (Alt+Links)")
}
pub fn tip_forward() -> &'static str {
    tr("Vor (Alt+Rechts)")
}
pub fn tip_up() -> &'static str {
    tr("Übergeordneter Ordner (Alt+Hoch)")
}
pub fn tip_reload() -> &'static str {
    tr("Neu laden (F5)")
}
pub fn tip_details() -> &'static str {
    tr("Details (Strg+1)")
}
pub fn tip_icons() -> &'static str {
    tr("Symbole (Strg+2)")
}
pub fn tip_new_folder() -> &'static str {
    tr("Neuer Ordner (Strg+Umschalt+N)")
}
pub fn tip_search() -> &'static str {
    tr("Suchen (Strg+F)")
}
pub fn tip_close_search() -> &'static str {
    tr("Suche schließen (Esc)")
}
pub fn search_label() -> &'static str {
    tr("Suchen nach:")
}
pub fn search_hint() -> &'static str {
    tr("Name oder Muster wie *.pdf")
}

// --- Columns and messages of the folder view ---

pub fn col_name() -> &'static str {
    tr("Name")
}
pub fn col_size() -> &'static str {
    tr("Größe")
}
pub fn col_type() -> &'static str {
    tr("Typ")
}
pub fn col_modified() -> &'static str {
    tr("Geändert")
}
pub fn col_place() -> &'static str {
    tr("Ort")
}
pub fn col_origin() -> &'static str {
    tr("Ursprünglicher Ort")
}
pub fn col_deleted() -> &'static str {
    tr("Gelöscht")
}
pub fn loading() -> &'static str {
    tr("Wird geladen …")
}
pub fn nothing_found() -> &'static str {
    tr("Nichts gefunden.")
}
pub fn trash_empty() -> &'static str {
    tr("Der Papierkorb ist leer.")
}
pub fn folder_empty() -> &'static str {
    tr("Dieser Ordner ist leer.")
}
pub fn searching() -> &'static str {
    tr("Suche läuft …")
}

// --- Messages when something fails ---

pub fn err_open() -> &'static str {
    tr("Das Öffnen ging nicht.")
}
pub fn err_open_some() -> &'static str {
    tr("Nicht alles ließ sich öffnen.")
}
pub fn err_terminal() -> &'static str {
    tr("Das Terminal ließ sich nicht öffnen.")
}
pub fn err_no_terminal() -> &'static str {
    tr("Es ist kein Terminal installiert.")
}
pub fn err_app_gone() -> &'static str {
    tr("Die Anwendung ist nicht mehr installiert.")
}
pub fn err_no_place() -> &'static str {
    tr("Diesen Ort gibt es nicht.")
}
pub fn err_address() -> &'static str {
    tr("Diese Adresse lässt sich nicht öffnen.")
}
pub fn err_address_hint() -> &'static str {
    tr("Nur Ordner auf diesem Rechner und der Papierkorb gehen.")
}
pub fn err_new_folder() -> &'static str {
    tr("Der Ordner ließ sich nicht anlegen.")
}
pub fn err_new_file() -> &'static str {
    tr("Die Datei ließ sich nicht anlegen.")
}
pub fn err_rename() -> &'static str {
    tr("Umbenennen ging nicht.")
}
pub fn err_association() -> &'static str {
    tr("Die Zuordnung ließ sich nicht speichern.")
}
pub fn err_job_start() -> &'static str {
    tr("Der Auftrag ließ sich nicht starten.")
}
pub fn err_folder_gone() -> &'static str {
    tr("Der Ordner ist nicht da.")
}
pub fn err_bookmarks() -> &'static str {
    tr("Die Lesezeichen ließen sich nicht speichern.")
}
pub fn err_mount() -> &'static str {
    tr("Das Laufwerk ließ sich nicht einhängen.")
}
pub fn err_eject() -> &'static str {
    tr("Das Laufwerk ließ sich nicht auswerfen.")
}
pub fn err_unmount() -> &'static str {
    tr("Das Laufwerk ließ sich nicht aushängen.")
}
pub fn err_props() -> &'static str {
    tr("Nicht alles ließ sich ändern.")
}

// --- Questions and the windows of file operations ---

pub fn delete_hint() -> &'static str {
    tr("Gelöschtes lässt sich nicht wiederherstellen.")
}
pub fn delete_button() -> &'static str {
    tr("&Löschen")
}
pub fn empty_trash_question() -> &'static str {
    tr("Den Papierkorb leeren?")
}
pub fn empty_trash_hint() -> &'static str {
    tr("Alles darin wird endgültig gelöscht.")
}
pub fn empty_trash_button() -> &'static str {
    tr("&Leeren")
}
pub fn bookmark_rename_title() -> &'static str {
    tr("Lesezeichen umbenennen")
}
pub fn bookmark_name_label() -> &'static str {
    tr("Name des Lesezeichens:")
}
pub fn rename_button() -> &'static str {
    tr("&Umbenennen")
}
pub fn open_with_title() -> &'static str {
    tr("Öffnen mit")
}
pub fn open_button() -> &'static str {
    tr("Ö&ffnen")
}
pub fn chooser_column() -> &'static str {
    tr("Anwendung")
}
pub fn jobs_title() -> &'static str {
    tr("Dateivorgänge")
}
pub fn job_fallback() -> &'static str {
    tr("Dateivorgang")
}
pub fn job_preparing() -> &'static str {
    tr("Vorbereiten …")
}
pub fn conflict_title() -> &'static str {
    tr("Konflikt")
}
pub fn conflict_merge_hint() -> &'static str {
    tr("Beim Zusammenführen kommt der Inhalt beider Ordner zusammen; bei gleichen Namen wird erneut gefragt.")
}
pub fn conflict_replace_hint() -> &'static str {
    tr("Beim Ersetzen wird die vorhandene Datei überschrieben.")
}
pub fn conflict_existing() -> &'static str {
    tr("Vorhanden")
}
pub fn conflict_incoming() -> &'static str {
    tr("Ersetzen durch")
}
pub fn conflict_for_all() -> &'static str {
    tr("Für &alle weiteren Konflikte übernehmen")
}
pub fn conflict_merge() -> &'static str {
    tr("&Zusammenführen")
}
pub fn conflict_replace() -> &'static str {
    tr("&Ersetzen")
}
pub fn conflict_skip() -> &'static str {
    tr("Ü&berspringen")
}
pub fn conflict_keep_both() -> &'static str {
    tr("&Beide behalten")
}
pub fn error_title() -> &'static str {
    tr("Fehler")
}
pub fn error_retry() -> &'static str {
    tr("&Erneut versuchen")
}
pub fn error_skip_all() -> &'static str {
    tr("&Alle überspringen")
}

// --- Properties ---

pub fn props_tab_general() -> &'static str {
    tr("&Allgemein")
}
pub fn props_tab_permissions() -> &'static str {
    tr("&Berechtigungen")
}
pub fn props_tab_open_with() -> &'static str {
    tr("Ö&ffnen mit")
}
pub fn props_content() -> &'static str {
    tr("Inhalt")
}
pub fn props_size_pending() -> &'static str {
    tr("wird berechnet …")
}
pub fn props_count_pending() -> &'static str {
    tr("wird gezählt …")
}
pub fn props_mixed_types() -> &'static str {
    tr("Verschiedene Typen")
}
pub fn props_created() -> &'static str {
    tr("Erstellt")
}
pub fn props_accessed() -> &'static str {
    tr("Zugriff")
}
pub fn props_owner() -> &'static str {
    tr("Besitzer")
}
pub fn props_group() -> &'static str {
    tr("Gruppe")
}
pub fn props_owner_may() -> &'static str {
    tr("Besitzer darf")
}
pub fn props_group_may() -> &'static str {
    tr("Gruppe darf")
}
pub fn props_others_may() -> &'static str {
    tr("Andere dürfen")
}
pub fn props_executable() -> &'static str {
    tr("Als &Programm ausführen erlauben")
}
pub fn props_recursive() -> &'static str {
    tr("Auch auf den &Inhalt der Ordner anwenden")
}
pub fn props_no_app() -> &'static str {
    tr("Für diesen Typ ist keine Anwendung bekannt.")
}
pub fn props_folder_app() -> &'static str {
    tr("Ordner und gemischte Auswahl öffnen im Dateimanager.")
}
pub fn one_file() -> &'static str {
    tr("1 Datei")
}
pub fn one_folder() -> &'static str {
    tr("1 Ordner")
}
pub fn access_none() -> &'static str {
    tr("Kein Zugriff")
}
pub fn access_read() -> &'static str {
    tr("Nur lesen")
}
pub fn access_read_write() -> &'static str {
    tr("Lesen und schreiben")
}
pub fn access_dir_read() -> &'static str {
    tr("Inhalt ansehen")
}
pub fn access_dir_write() -> &'static str {
    tr("Inhalt ansehen und ändern")
}

// --- The list of keyboard shortcuts in the help ---

pub fn shortcuts_title() -> &'static str {
    tr("Tastenkürzel")
}
pub fn help_keys_tabs() -> &'static str {
    tr("Strg+T, Strg+W")
}
pub fn help_tabs() -> &'static str {
    tr("Tab öffnen, schließen")
}
pub fn help_keys_next_tab() -> &'static str {
    tr("Strg+Tab")
}
pub fn help_next_tab() -> &'static str {
    tr("Nächster Tab")
}
pub fn help_keys_history() -> &'static str {
    tr("Alt+Links, Alt+Rechts")
}
pub fn help_history() -> &'static str {
    tr("Zurück, vor")
}
pub fn help_keys_up() -> &'static str {
    tr("Alt+Hoch, Rücktaste")
}
pub fn help_rename() -> &'static str {
    tr("Umbenennen")
}
pub fn help_new_folder() -> &'static str {
    tr("Neuer Ordner")
}
pub fn help_up() -> &'static str {
    tr("Übergeordneter Ordner")
}
pub fn help_location() -> &'static str {
    tr("Ort eingeben")
}
pub fn help_search() -> &'static str {
    tr("Suchen")
}
pub fn help_reload() -> &'static str {
    tr("Neu laden")
}
pub fn help_keys_panes() -> &'static str {
    tr("F6, Umschalt+F6")
}
pub fn help_panes() -> &'static str {
    tr("Nächster, voriger Bereich")
}
pub fn help_keys_clipboard() -> &'static str {
    tr("Strg+C, Strg+X, Strg+V")
}
pub fn help_clipboard() -> &'static str {
    tr("Kopieren, ausschneiden, einfügen")
}
pub fn help_keys_undo() -> &'static str {
    tr("Strg+Z, Strg+Umschalt+Z")
}
pub fn help_undo() -> &'static str {
    tr("Rückgängig, wiederholen")
}
pub fn help_keys_delete() -> &'static str {
    tr("Entf, Umschalt+Entf")
}
pub fn help_delete() -> &'static str {
    tr("Papierkorb, endgültig löschen")
}
pub fn help_hidden() -> &'static str {
    tr("Versteckte Dateien")
}
pub fn help_keys_view() -> &'static str {
    tr("Strg+1, Strg+2, Strg+Plus")
}
pub fn help_view() -> &'static str {
    tr("Details, Symbole, größer")
}
pub fn help_keys_props() -> &'static str {
    tr("Alt+Eingabe, Menütaste")
}
pub fn help_props() -> &'static str {
    tr("Eigenschaften, Kontextmenü")
}

// --- Keys as the menus show them ---

pub fn key_ctrl_n() -> &'static str {
    tr("Strg+N")
}
pub fn key_ctrl_t() -> &'static str {
    tr("Strg+T")
}
pub fn key_ctrl_w() -> &'static str {
    tr("Strg+W")
}
pub fn key_ctrl_q() -> &'static str {
    tr("Strg+Q")
}
pub fn key_ctrl_z() -> &'static str {
    tr("Strg+Z")
}
pub fn key_ctrl_shift_z() -> &'static str {
    tr("Strg+Umschalt+Z")
}
pub fn key_ctrl_x() -> &'static str {
    tr("Strg+X")
}
pub fn key_ctrl_c() -> &'static str {
    tr("Strg+C")
}
pub fn key_ctrl_v() -> &'static str {
    tr("Strg+V")
}
pub fn key_ctrl_a() -> &'static str {
    tr("Strg+A")
}
pub fn key_ctrl_shift_i() -> &'static str {
    tr("Strg+Umschalt+I")
}
pub fn key_ctrl_f() -> &'static str {
    tr("Strg+F")
}
pub fn key_ctrl_l() -> &'static str {
    tr("Strg+L")
}
pub fn key_ctrl_h() -> &'static str {
    tr("Strg+H")
}
pub fn key_ctrl_d() -> &'static str {
    tr("Strg+D")
}
pub fn key_ctrl_1() -> &'static str {
    tr("Strg+1")
}
pub fn key_ctrl_2() -> &'static str {
    tr("Strg+2")
}
pub fn key_ctrl_0() -> &'static str {
    tr("Strg+0")
}
pub fn key_ctrl_plus() -> &'static str {
    tr("Strg++")
}
pub fn key_ctrl_minus() -> &'static str {
    tr("Strg+-")
}
pub fn key_ctrl_shift_n() -> &'static str {
    tr("Strg+Umschalt+N")
}
pub fn key_alt_enter() -> &'static str {
    tr("Alt+Eingabe")
}
pub fn key_alt_left() -> &'static str {
    tr("Alt+Links")
}
pub fn key_alt_right() -> &'static str {
    tr("Alt+Rechts")
}
pub fn key_alt_up() -> &'static str {
    tr("Alt+Hoch")
}
pub fn key_alt_home() -> &'static str {
    tr("Alt+Pos1")
}
pub fn key_delete() -> &'static str {
    tr("Entf")
}
pub fn key_shift_delete() -> &'static str {
    tr("Umschalt+Entf")
}

// --- Menus; `&` marks the mnemonic ---

pub fn menu_file() -> &'static str {
    tr("&Datei")
}
pub fn menu_edit() -> &'static str {
    tr("&Bearbeiten")
}
pub fn menu_view() -> &'static str {
    tr("&Ansicht")
}
pub fn menu_go() -> &'static str {
    tr("&Gehe zu")
}
pub fn menu_help() -> &'static str {
    tr("&Hilfe")
}
pub fn m_new_window() -> &'static str {
    tr("Neues &Fenster")
}
pub fn m_new_tab() -> &'static str {
    tr("Neuer &Tab")
}
pub fn m_new_folder() -> &'static str {
    tr("Neuer &Ordner …")
}
pub fn m_new_file() -> &'static str {
    tr("Neue leere &Datei …")
}
pub fn m_open() -> &'static str {
    tr("Ö&ffnen")
}
pub fn m_open_terminal() -> &'static str {
    tr("Im &Terminal öffnen")
}
pub fn m_properties() -> &'static str {
    tr("&Eigenschaften")
}
pub fn m_close_tab() -> &'static str {
    tr("Tab &schließen")
}
pub fn m_quit() -> &'static str {
    tr("&Beenden")
}
pub fn m_undo() -> &'static str {
    tr("&Rückgängig")
}
pub fn m_redo() -> &'static str {
    tr("&Wiederholen")
}
pub fn m_cut() -> &'static str {
    tr("&Ausschneiden")
}
pub fn m_copy() -> &'static str {
    tr("&Kopieren")
}
pub fn m_paste() -> &'static str {
    tr("&Einfügen")
}
pub fn m_rename() -> &'static str {
    tr("&Umbenennen …")
}
pub fn m_trash() -> &'static str {
    tr("In den &Papierkorb")
}
pub fn m_delete() -> &'static str {
    tr("Endgültig &löschen …")
}
pub fn m_select_all() -> &'static str {
    tr("&Alles auswählen")
}
pub fn m_invert() -> &'static str {
    tr("Auswahl u&mkehren")
}
pub fn m_search() -> &'static str {
    tr("&Suchen …")
}
pub fn m_details() -> &'static str {
    tr("&Details")
}
pub fn m_icons() -> &'static str {
    tr("&Symbole")
}
pub fn m_sort() -> &'static str {
    tr("&Sortieren nach")
}
pub fn m_sort_name() -> &'static str {
    tr("&Name")
}
pub fn m_sort_size() -> &'static str {
    tr("&Größe")
}
pub fn m_sort_type() -> &'static str {
    tr("&Typ")
}
pub fn m_sort_modified() -> &'static str {
    tr("Ä&nderungsdatum")
}
pub fn m_sort_descending() -> &'static str {
    tr("&Absteigend")
}
pub fn m_sort_dirs_first() -> &'static str {
    tr("&Ordner zuerst")
}
pub fn m_hidden() -> &'static str {
    tr("&Versteckte Dateien")
}
pub fn m_zoom_in() -> &'static str {
    tr("Ver&größern")
}
pub fn m_zoom_out() -> &'static str {
    tr("Ver&kleinern")
}
pub fn m_zoom_reset() -> &'static str {
    tr("&Normalgröße")
}
pub fn m_reload() -> &'static str {
    tr("&Neu laden")
}
pub fn m_back() -> &'static str {
    tr("&Zurück")
}
pub fn m_forward() -> &'static str {
    tr("&Vor")
}
pub fn m_up() -> &'static str {
    tr("Ü&bergeordneter Ordner")
}
pub fn m_home() -> &'static str {
    tr("&Persönlicher Ordner")
}
pub fn m_go_trash() -> &'static str {
    tr("Papier&korb")
}
pub fn m_location() -> &'static str {
    tr("&Ort eingeben …")
}
pub fn m_bookmark_add() -> &'static str {
    tr("&Lesezeichen hinzufügen")
}
pub fn m_bookmark_remove() -> &'static str {
    tr("&Lesezeichen entfernen")
}
pub fn m_shortcuts() -> &'static str {
    tr("&Tastenkürzel")
}
pub fn m_about() -> &'static str {
    tr("Ü&ber den Dateimanager")
}
pub fn m_restore() -> &'static str {
    tr("&Wiederherstellen")
}
pub fn m_empty_trash() -> &'static str {
    tr("Papierkorb &leeren …")
}
pub fn m_other_app() -> &'static str {
    tr("&Andere Anwendung …")
}
pub fn err_bluetooth() -> &'static str {
    tr("Die Dateien konnten nicht gesendet werden.")
}
pub fn err_phone() -> &'static str {
    tr("StarSync konnte nicht gestartet werden.")
}
pub fn m_phone_send() -> &'static str {
    tr("Ans &Telefon senden")
}
pub fn m_bluetooth_send() -> &'static str {
    tr("Per &Bluetooth senden")
}
pub fn m_open_with() -> &'static str {
    tr("Öffnen &mit")
}
pub fn m_open_in_tab() -> &'static str {
    tr("In neuem &Tab öffnen")
}
pub fn m_paste_into() -> &'static str {
    tr("In den Ordner &einfügen")
}
pub fn m_remove() -> &'static str {
    tr("&Entfernen")
}
pub fn m_unmount() -> &'static str {
    tr("&Aushängen")
}
pub fn m_mount() -> &'static str {
    tr("&Einhängen")
}
pub fn m_eject() -> &'static str {
    tr("Aus&werfen")
}
pub fn m_close_other_tabs() -> &'static str {
    tr("&Andere Tabs schließen")
}

// --- Command line ---

pub fn cli_usage() -> &'static str {
    tr("\
Aufruf: orbit-files [OPTIONEN] [ORT …]

Öffnet jeden ORT (Ordner, Datei, file://- oder trash:///-Adresse) in einem
eigenen Tab. Bei einer Datei wird ihr Ordner geöffnet und sie ausgewählt.

Optionen:
  --dbus             auf Aufrufe am Sitzungsbus warten
  --select DATEI     Ordner von DATEI öffnen und DATEI auswählen
  --stats            Startzeit, Ladezeit und Speicher ausgeben
  --quit-after MS    nach MS Millisekunden beenden (für Messungen)
  --mock-drives      erfundene Laufwerke zeigen (für Bildschirmfotos)
  -h, --help         diese Hilfe zeigen
")
}
pub fn cli_select_needs_file() -> &'static str {
    tr("--select braucht eine Datei")
}
pub fn cli_quit_needs_ms() -> &'static str {
    tr("--quit-after braucht Millisekunden")
}

pub fn cli_not_local(input: impl Display) -> String {
    tr!("„{input}“ ist keine lokale Adresse", input = input)
}

pub fn cli_missing(input: impl Display) -> String {
    tr!("„{input}“ gibt es nicht", input = input)
}

pub fn cli_bad_duration(value: impl Display) -> String {
    tr!("ungültige Dauer: {value}", value = value)
}

pub fn cli_unknown_option(option: impl Display) -> String {
    tr!("unbekannte Option {option}", option = option)
}

/// Lines of `--stats`.
pub fn stats_first_frame(frame_ms: f64, process_ms: f64) -> String {
    tr!(
        "erstes Bild nach {bild} ms (Prozessstart {start} ms)",
        bild = format_args!("{frame_ms:.1}"),
        start = format_args!("{process_ms:.1}")
    )
}

pub fn stats_first_rows(entries: usize, ms: f64) -> String {
    tr!(
        "erste {entries} Einträge nach {ms} ms",
        entries = entries,
        ms = format_args!("{ms:.1}")
    )
}

pub fn stats_loaded(entries: usize, ms: f64) -> String {
    tr!(
        "geladen: {entries} Einträge nach {ms} ms",
        entries = entries,
        ms = format_args!("{ms:.1}")
    )
}

pub fn stats_summary(entries: usize, mib: f64, frames: impl Display) -> String {
    tr!(
        "Einträge {entries}, Speicher {mib} MiB, Bilder {frames}",
        entries = entries,
        mib = format_args!("{mib:.1}"),
        frames = frames
    )
}

// --- Texts with parts filled in ---

/// Title of a main window showing `place`.
pub fn window_title(place: impl Display) -> String {
    tr!("{place} – {app}", place = place, app = app_name())
}

pub fn search_title(query: impl Display, place: impl Display) -> String {
    tr!(
        "Suche nach „{query}“ – {place}",
        query = query,
        place = place
    )
}

pub fn hits(n: usize) -> String {
    tr!("{n} Treffer", n = n)
}

/// Hits while the search still runs.
pub fn hits_so_far(n: usize) -> String {
    tr!("{n} Treffer …", n = n)
}

pub fn free_space(size: impl Display) -> String {
    tr!("Freier Speicher: {size}", size = size)
}

pub fn folder_unreadable(reason: impl Display) -> String {
    tr!(
        "Der Ordner lässt sich nicht öffnen: {reason}",
        reason = reason
    )
}

pub fn not_found(path: impl Display) -> String {
    tr!("„{path}“ wurde nicht gefunden.", path = path)
}

pub fn gone(path: impl Display) -> String {
    tr!("„{path}“ gibt es nicht mehr.", path = path)
}

pub fn exists_here(name: impl Display) -> String {
    tr!("„{name}“ gibt es hier schon.", name = name)
}

pub fn exists_again(name: impl Display) -> String {
    tr!("„{name}“ gibt es inzwischen wieder.", name = name)
}

pub fn exists_again_at_origin(name: impl Display) -> String {
    tr!("„{name}“ gibt es am alten Ort schon wieder.", name = name)
}

/// Menu entry "undo: move".
pub fn undo_of(what: impl Display) -> String {
    tr!("&Rückgängig: {what}", what = what)
}

pub fn redo_of(what: impl Display) -> String {
    tr!("&Wiederholen: {what}", what = what)
}

pub fn open_with_app(app: impl Display) -> String {
    tr!("Ö&ffnen mit {app}", app = app)
}

pub fn open_with_question(name: impl Display) -> String {
    tr!("Womit soll „{name}“ geöffnet werden?", name = name)
}

pub fn open_many_with_question(n: usize) -> String {
    tr!(
        "Womit sollen {objekte} geöffnet werden?",
        objekte = format::objects(n)
    )
}

pub fn always_use_for(kind: impl Display) -> String {
    tr!("Immer für „{kind}“ verwenden", kind = kind)
}

pub fn open_type_with(kind: impl Display) -> String {
    tr!("Dateien vom Typ „{kind}“ öffnen mit:", kind = kind)
}

pub fn delete_question(name: impl Display) -> String {
    tr!("„{name}“ endgültig löschen?", name = name)
}

pub fn delete_many_question(n: usize) -> String {
    tr!("{objekte} endgültig löschen?", objekte = format::objects(n))
}

pub fn conflict_folder(name: impl Display) -> String {
    tr!("Den Ordner „{name}“ gibt es hier schon.", name = name)
}

pub fn conflict_file(name: impl Display) -> String {
    tr!("Die Datei „{name}“ gibt es hier schon.", name = name)
}

pub fn modified_on(date: impl Display) -> String {
    tr!("Geändert: {date}", date = date)
}

/// Heading when `job` stumbled over the entry `name`.
pub fn job_failed_on(job: impl Display, name: impl Display) -> String {
    tr!("{job}: „{name}“ ging nicht.", job = job, name = name)
}

pub fn job_incomplete(job: impl Display) -> String {
    tr!("{job}: nicht alles ging.", job = job)
}

/// Closes a list of errors that was cut short.
pub fn and_more(n: usize) -> String {
    tr!("\n… und {n} weitere", n = n)
}

/// Progress while a job still counts what it has to do.
pub fn counted(n: usize) -> String {
    tr!("{objekte} gezählt", objekte = format::objects(n))
}

/// "3 MB von 40 MB".
pub fn of(done: impl Display, total: impl Display) -> String {
    tr!("{done} von {total}", done = done, total = total)
}

pub fn per_second(size: impl Display) -> String {
    tr!(" · {size}/s", size = size)
}

pub fn files(n: impl Display) -> String {
    tr!("{n} Dateien", n = n)
}

pub fn folders(n: impl Display) -> String {
    tr!("{n} Ordner", n = n)
}

pub fn unreadable(n: impl Display) -> String {
    tr!(" ({n} nicht lesbar)", n = n)
}

pub fn properties_of(name: impl Display) -> String {
    tr!("Eigenschaften von „{name}“", name = name)
}

pub fn properties_of_many(n: usize) -> String {
    tr!("Eigenschaften von {objekte}", objekte = format::objects(n))
}
