#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(unix)]

use std::fs;
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use cdc_core::{AudioTools, SessionEvent, SessionOptions, StopHandle, run};
use cdc_protocol::{Message, VideoProfile};
use cdc_testsender::{Options as SenderOptions, serve_controllable};

fn ffmpeg_disponivel() -> bool {
    Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .output()
        .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains(" aac "))
}

fn script(dir: &Path, nome: &str, corpo: &str) -> String {
    let caminho = dir.join(nome);
    fs::write(&caminho, format!("#!/bin/sh\n{corpo}\n")).unwrap();
    fs::set_permissions(&caminho, fs::Permissions::from_mode(0o755)).unwrap();
    caminho.to_string_lossy().into_owned()
}

fn pasta() -> PathBuf {
    let p = std::env::temp_dir().join(format!("cdc-microfone-{}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

fn esperar<T>(
    eventos: &Receiver<SessionEvent>,
    mut quer: impl FnMut(&SessionEvent) -> Option<T>,
) -> T {
    let limite = Instant::now() + Duration::from_secs(15);
    loop {
        let falta = limite
            .checked_duration_since(Instant::now())
            .expect("o evento esperado não chegou a tempo");
        let evento = eventos
            .recv_timeout(falta)
            .expect("a sessão terminou antes");
        if let Some(achado) = quer(&evento) {
            return achado;
        }
    }
}

fn tamanho(arquivo: &Path) -> u64 {
    fs::metadata(arquivo).map_or(0, |m| m.len())
}

fn esperar_crescer(arquivo: &Path, minimo: u64) {
    let limite = Instant::now() + Duration::from_secs(15);
    while tamanho(arquivo) < minimo {
        assert!(
            Instant::now() < limite,
            "o áudio não chegou ao microfone virtual"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

fn energia(amostras: &[i16], freq: f64) -> f64 {
    let k = 2.0 * (2.0 * std::f64::consts::PI * freq / 48000.0).cos();
    let (mut s1, mut s2) = (0.0f64, 0.0f64);
    for &x in amostras {
        let s0 = f64::from(x) + k * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    (s1 * s1 + s2 * s2 - k * s1 * s2) / amostras.len() as f64
}

#[test]
fn audio_do_celular_chega_ao_microfone_virtual_e_para_ao_desligar() {
    if !ffmpeg_disponivel() {
        eprintln!("ffmpeg sem o codificador aac: teste pulado");
        return;
    }
    let dir = pasta();
    let saida = dir.join("saida.pcm");
    let tools = AudioTools {
        pw_loopback: script(&dir, "pw-loopback", "exec sleep 60"),
        pw_cat: script(&dir, "pw-cat", &format!("exec cat > {}", saida.display())),
    };

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let porta = listener.local_addr().unwrap().port();
    let _celular = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        serve_controllable(stream, &SenderOptions::new(VideoProfile::Hd, 60))
    });

    let (tx, eventos) = mpsc::channel();
    let parar = StopHandle::new();
    let sessao = {
        let parar = parar.clone();
        thread::spawn(move || {
            let stream = TcpStream::connect(("127.0.0.1", porta)).unwrap();
            let opcoes = SessionOptions {
                microphone: true,
                audio_tools: tools,
                ..SessionOptions::default()
            };
            run(stream, &opcoes, &parar, |e| {
                let _ = tx.send(e);
            })
        })
    };

    let desligado = esperar(&eventos, |e| match e {
        SessionEvent::Capabilities { audio, .. } => Some(*audio),
        _ => None,
    });
    assert!(!desligado);

    parar.send(&Message::AudioSet { enabled: true }).unwrap();
    let ligado = esperar(&eventos, |e| match e {
        SessionEvent::Capabilities { audio, .. } => Some(*audio),
        _ => None,
    });
    assert!(ligado);
    esperar_crescer(&saida, 96_000);

    let bytes = fs::read(&saida).unwrap();
    let amostras: Vec<i16> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .skip(4800)
        .map(|c| i16::from_le_bytes([c[0], c[1]]))
        .collect();
    assert!(amostras.len() > 10_000);
    let rms = (amostras
        .iter()
        .map(|&x| f64::from(x) * f64::from(x))
        .sum::<f64>()
        / amostras.len() as f64)
        .sqrt();
    assert!(rms > 200.0, "áudio mudo (rms {rms})");
    let tom = energia(&amostras, 1000.0);
    let fora = energia(&amostras, 3000.0).max(1.0);
    assert!(tom / fora > 50.0, "o tom de 1 kHz não passou intacto");

    parar.send(&Message::AudioSet { enabled: false }).unwrap();
    let desligou = esperar(&eventos, |e| match e {
        SessionEvent::Capabilities { audio, .. } => Some(*audio),
        _ => None,
    });
    assert!(!desligou);
    thread::sleep(Duration::from_millis(500));
    let depois = tamanho(&saida);
    thread::sleep(Duration::from_millis(700));
    assert_eq!(
        tamanho(&saida),
        depois,
        "o áudio continuou depois de desligar"
    );

    parar.stop();
    let relatorio = sessao.join().unwrap().unwrap();
    assert!(relatorio.audio_frames > 20);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sem_o_microfone_virtual_pedido_o_audio_e_descartado_sem_derrubar_a_sessao() {
    if !ffmpeg_disponivel() {
        eprintln!("ffmpeg sem o codificador aac: teste pulado");
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let porta = listener.local_addr().unwrap().port();
    let _celular = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        serve_controllable(stream, &SenderOptions::new(VideoProfile::Hd, 60))
    });

    let (tx, eventos) = mpsc::channel();
    let parar = StopHandle::new();
    let sessao = {
        let parar = parar.clone();
        thread::spawn(move || {
            let stream = TcpStream::connect(("127.0.0.1", porta)).unwrap();
            run(stream, &SessionOptions::default(), &parar, |e| {
                let _ = tx.send(e);
            })
        })
    };
    esperar(&eventos, |e| {
        matches!(e, SessionEvent::Capabilities { .. }).then_some(())
    });
    parar.send(&Message::AudioSet { enabled: true }).unwrap();
    esperar(&eventos, |e| match e {
        SessionEvent::Capabilities { audio: true, .. } => Some(()),
        _ => None,
    });
    thread::sleep(Duration::from_millis(800));
    parar.stop();
    let relatorio = sessao.join().unwrap().unwrap();
    assert!(relatorio.audio_frames > 5);
}
