// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Command line client for the compositor IPC socket.

use std::process::ExitCode;

use orbit_i18n::tr;
use orbit_ipc::client::Client;
use orbit_ipc::{quote_word, socket_path, Action, HeadInfo, Request, StateData};

fn usage() -> &'static str {
    tr("Aufruf: orbitctl <befehl>

Befehle:
  state [--json]            Bildschirme, Desktops und Fenster zeigen
  outputs [--json]          Alle angeschlossenen Bildschirme mit ihren Modi zeigen
  output <name> <änderung>  Einen Bildschirm ändern und das merken:
                            mode <BxH[@Hz]> | scale <s> | position <x> <y> |
                            enable | disable | mirror <name|off>
  action <aktion...>        Eine Aktion ausführen, z. B. 'action desktop 2'
  screenshot <datei> [name] Das Bild eines Bildschirms als PNG speichern
  type <text>               Text ins aktive Fenster tippen, bei jeder Belegung
  inject-key <tasten>       Nur ohne Bildschirm: eine Tastenkombination tippen
  inject-pointer <x> <y> [left|middle|right | scroll <n>]
                            Nur ohne Bildschirm: Zeiger bewegen, klicken, scrollen
  perf [--reset] [--json]   Statistik der letzten Bildfolgen
  bench-drag <fenster> move|resize <dx> <dy> [ms]
                            Messung: ein Fenster hin und zurück ziehen
  subscribe                 Ereignisse als JSON-Zeilen ausgeben, bis zum Abbruch
  reload                    compositor.toml neu laden
  quit                      Den Compositor beenden

Der Socket ist $ORBIT_SOCKET oder $XDG_RUNTIME_DIR/pinkstaros/comp.sock.")
}

/// The session hands the language of the settings on in `LANGUAGE`; the
/// settings themselves are out of reach for this crate.
fn set_language() {
    orbit_i18n::add_catalog(include_str!("../../i18n/en.toml"));
    let wanted = std::env::var("LANGUAGE").unwrap_or_default();
    let first = wanted.split([':', '_']).next().unwrap_or_default();
    orbit_i18n::set_language(orbit_i18n::resolve_from_env(first));
}

fn main() -> ExitCode {
    orbit_cli::version!();
    set_language();
    let args: Vec<String> = orbit_cli::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("orbitctl: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let Some(command) = args.first() else {
        orbit_cli::say(usage());
        return Ok(());
    };
    let rest = &args[1..];
    let request = match command.as_str() {
        "state" => Request::State,
        "outputs" => Request::Outputs,
        "output" => {
            let text = std::iter::once("output".to_owned())
                .chain(rest.iter().map(|a| quote_word(a)))
                .collect::<Vec<_>>()
                .join(" ");
            text.parse::<Action>().map_err(|e| e.to_string())?;
            Request::Action { action: text }
        }
        "action" => {
            // Several arguments come from a shell that already split them;
            // quote them again so 'spawn sh -c "a b"' survives the trip.
            let text = match rest {
                [single] => single.clone(),
                [verb, args @ ..] => std::iter::once(verb.clone())
                    .chain(args.iter().map(|a| quote_word(a)))
                    .collect::<Vec<_>>()
                    .join(" "),
                [] => String::new(),
            };
            // Validate locally for a friendlier error before connecting.
            text.parse::<Action>().map_err(|e| e.to_string())?;
            Request::Action { action: text }
        }
        "screenshot" => {
            let path = rest
                .first()
                .ok_or(tr("screenshot braucht einen Dateinamen"))?;
            let absolute = std::path::absolute(path).map_err(|e| e.to_string())?;
            Request::Screenshot {
                path: absolute.to_string_lossy().into_owned(),
                output: rest.get(1).cloned(),
                presented: false,
            }
        }
        "type" => Request::Type {
            text: rest.first().ok_or(tr("type braucht einen Text"))?.clone(),
        },
        "inject-key" => Request::InjectKey {
            combo: rest
                .first()
                .ok_or(tr("inject-key braucht eine Tastenkombination"))?
                .clone(),
        },
        "inject-pointer" => {
            let coord = |i: usize| -> Result<f64, String> {
                rest.get(i)
                    .ok_or(tr("inject-pointer braucht x und y"))?
                    .parse()
                    .map_err(|_| tr("x und y müssen Zahlen sein").to_owned())
            };
            let (button, scroll) = match rest.get(2).map(String::as_str) {
                Some("scroll") => (
                    None,
                    rest.get(3)
                        .ok_or(tr("scroll braucht eine Anzahl Rasten"))?
                        .parse()
                        .map_err(|_| {
                            tr("die Anzahl Rasten muss eine ganze Zahl sein").to_owned()
                        })?,
                ),
                other => (other.map(str::to_owned), 0),
            };
            Request::InjectPointer {
                x: coord(0)?,
                y: coord(1)?,
                button,
                scroll,
            }
        }
        "perf" => Request::Perf {
            reset: rest.iter().any(|a| a == "--reset"),
        },
        "bench-drag" => {
            let number = |i: usize, what: &str| -> Result<i64, String> {
                rest.get(i)
                    .ok_or(tr!("bench-drag braucht {was}", was = what))?
                    .parse()
                    .map_err(|_| tr!("{was} muss eine ganze Zahl sein", was = what))
            };
            let resize = match rest.get(1).map(String::as_str) {
                Some("move") => false,
                Some("resize") => true,
                _ => return Err(tr("bench-drag braucht 'move' oder 'resize'").into()),
            };
            Request::BenchDrag {
                window: number(0, tr("eine Fensternummer"))? as u64,
                resize,
                dx: number(2, "dx")? as i32,
                dy: number(3, "dy")? as i32,
                ms: if rest.len() > 4 {
                    number(4, tr("eine Dauer"))?.clamp(1, 60_000) as u32
                } else {
                    1000
                },
            }
        }
        "subscribe" => Request::Subscribe,
        "reload" => Request::Reload,
        "quit" => Request::Quit,
        "-h" | "--help" | "help" => {
            orbit_cli::say(usage());
            return Ok(());
        }
        other => {
            return Err(format!(
                "{}\n\n{}",
                tr!("unbekannter Befehl '{befehl}'", befehl = other),
                usage()
            ))
        }
    };

    let path = socket_path().ok_or(tr("weder ORBIT_SOCKET noch XDG_RUNTIME_DIR ist gesetzt"))?;
    let mut client = Client::connect(&path).map_err(|e| {
        tr!(
            "keine Verbindung zu {pfad}: {e}",
            pfad = path.display(),
            e = e
        )
    })?;
    let response = client.request(&request).map_err(|e| e.to_string())?;
    if !response.ok {
        return Err(response
            .error
            .unwrap_or_else(|| tr("die Anfrage ist fehlgeschlagen").into()));
    }

    match request {
        Request::State => {
            let data = response.data.unwrap_or_default();
            if rest.iter().any(|a| a == "--json") {
                orbit_cli::say(data);
            } else {
                let state: StateData = serde_json::from_value(data)
                    .map_err(|e| tr!("unverständliche Antwort: {e}", e = e))?;
                print_state(&state);
            }
        }
        Request::Perf { .. } if !rest.iter().any(|a| a == "--json") => {
            print_perf(&response.data.unwrap_or_default());
        }
        Request::Outputs => {
            let data = response.data.unwrap_or_default();
            if rest.iter().any(|a| a == "--json") {
                orbit_cli::say(data);
            } else {
                let heads: Vec<HeadInfo> = serde_json::from_value(data)
                    .map_err(|e| tr!("unverständliche Antwort: {e}", e = e))?;
                print_heads(&heads);
            }
        }
        Request::Subscribe => loop {
            let event = client.next_event().map_err(|e| e.to_string())?;
            orbit_cli::sayln!(
                "{}",
                serde_json::to_string(&event).map_err(|e| e.to_string())?
            );
        },
        _ => {
            if let Some(data) = response.data {
                orbit_cli::say(data);
            }
        }
    }
    Ok(())
}

fn print_heads(heads: &[HeadInfo]) {
    for head in heads {
        let status = match (&head.mirror, head.enabled) {
            (_, false) => tr("aus").to_owned(),
            (Some(source), true) => tr!("spiegelt {name}", name = source),
            (None, true) => tr("an").to_owned(),
        };
        let mode = head.mode.map(|m| m.text()).unwrap_or_else(|| "-".into());
        orbit_cli::sayln!(
            "{} {} ({status}) {mode} +{}+{} Scale {}",
            tr("Bildschirm"),
            head.name,
            head.x,
            head.y,
            head.scale
        );
        let maker: Vec<&str> = [&head.make, &head.model, &head.serial]
            .into_iter()
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .collect();
        if !maker.is_empty() {
            orbit_cli::sayln!("  {}", maker.join(" / "));
        }
        if !head.edid.is_empty() {
            orbit_cli::sayln!("  {}: {}", tr("EDID-Kennung"), head.edid);
        }
        if head.physical_width_mm > 0 && head.physical_height_mm > 0 {
            orbit_cli::sayln!(
                "  {} mm x {} mm",
                head.physical_width_mm,
                head.physical_height_mm
            );
        }
        for m in &head.modes {
            let current = if Some(*m) == head.mode { " *" } else { "" };
            let preferred = if m.preferred { tr(" (bevorzugt)") } else { "" };
            orbit_cli::sayln!("  {}{current}{preferred}", m.text());
        }
    }
}

fn print_state(state: &StateData) {
    if state.locked {
        orbit_cli::sayln!("{}", tr("Gesperrt"));
    }
    for output in &state.outputs {
        orbit_cli::sayln!(
            "{} {} {}x{}+{}+{} Scale {} Desktop {}{}",
            tr("Bildschirm"),
            output.name,
            output.width,
            output.height,
            output.x,
            output.y,
            output.scale,
            output.active_desktop,
            if output.powered { "" } else { tr(" (aus)") }
        );
        for desktop in output.desktops.iter().filter(|d| !d.windows.is_empty()) {
            let ids: Vec<String> = desktop.windows.iter().map(u64::to_string).collect();
            let mode = if desktop.tiling {
                tr("gekachelt")
            } else {
                tr("frei")
            };
            orbit_cli::sayln!("  Desktop {} ({mode}): {}", desktop.index, ids.join(", "));
        }
    }
    for w in &state.windows {
        let mut flags = Vec::new();
        for (set, name) in [
            (w.focused, tr("fokussiert")),
            (w.floating, tr("schwebend")),
            (w.fullscreen, tr("vollbild")),
            (w.maximized, tr("maximiert")),
            (w.minimized, tr("minimiert")),
            (w.keep_above, tr("vorn")),
            (w.urgent, tr("dringend")),
            (w.xwayland, "x11"),
        ] {
            if set {
                flags.push(name);
            }
        }
        orbit_cli::sayln!(
            "{} {} [{}] \"{}\" {}/{} {}x{}+{}+{} {}",
            tr("Fenster"),
            w.id,
            w.app_id,
            w.title,
            w.output,
            w.desktop,
            w.width,
            w.height,
            w.x,
            w.y,
            flags.join(" ")
        );
    }
}

/// One line per burst: frames, missed VBlanks, render times and the parts
/// of the slowest frame.
fn print_perf(data: &serde_json::Value) {
    let bursts = data.as_array().map(Vec::as_slice).unwrap_or_default();
    if bursts.is_empty() {
        orbit_cli::sayln!("{}", tr("keine Bildfolgen aufgezeichnet"));
        return;
    }
    let ms = |v: &serde_json::Value, key: &str| v[key].as_u64().unwrap_or(0) as f64 / 1000.0;
    for b in bursts {
        let frames = b["frames"].as_u64().unwrap_or(0).max(1) as f64;
        let renders = b["renders"].as_u64().unwrap_or(0).max(1) as f64;
        let (sum, worst) = (&b["sum"], &b["worst"]);
        orbit_cli::sayln!(
            "{} frames={} missed={} max_interval={:.1}ms render avg={:.2}ms max={:.2}ms",
            b["output"].as_str().unwrap_or("?"),
            b["frames"],
            b["missed"],
            b["max_interval_ms"].as_f64().unwrap_or(0.0),
            b["avg_render_ms"].as_f64().unwrap_or(0.0),
            b["max_render_ms"].as_f64().unwrap_or(0.0),
        );
        orbit_cli::sayln!(
            "  avg/frame: layout={:.2} deco={:.2} commit={:.2} build={:.2} composite={:.2} post={:.2} submit={:.2} ms, upload={:.0} KiB",
            ms(sum, "layout_us") / frames,
            ms(sum, "decoration_us") / frames,
            ms(sum, "commit_us") / frames,
            ms(sum, "build_us") / renders,
            ms(sum, "composite_us") / renders,
            ms(sum, "post_us") / renders,
            ms(sum, "submit_us") / renders,
            sum["upload_bytes"].as_u64().unwrap_or(0) as f64 / 1024.0 / frames,
        );
        orbit_cli::sayln!(
            "  worst:     layout={:.2} deco={:.2} commit={:.2} build={:.2} composite={:.2} post={:.2} submit={:.2} ms (cpu {:.2}), upload={} KiB",
            ms(worst, "layout_us"),
            ms(worst, "decoration_us"),
            ms(worst, "commit_us"),
            ms(worst, "build_us"),
            ms(worst, "composite_us"),
            ms(worst, "post_us"),
            ms(worst, "submit_us"),
            ms(worst, "cpu_us"),
            worst["upload_bytes"].as_u64().unwrap_or(0) / 1024,
        );
    }
}
