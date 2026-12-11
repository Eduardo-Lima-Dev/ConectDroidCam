use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cdc_protocol::AacConfig;

pub const MIC_NAME: &str = "cdc_mic";
pub const MIC_INPUT_NAME: &str = "cdc_mic_entrada";
const MIC_DESCRIPTION: &str = "ConectDroidCam Microfone";
const OUTPUT_RATE: &str = "48000";
const QUEUE_FRAMES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioTools {
    pub pw_loopback: String,
    pub pw_cat: String,
}

impl Default for AudioTools {
    fn default() -> Self {
        Self {
            pw_loopback: "pw-loopback".into(),
            pw_cat: "pw-cat".into(),
        }
    }
}

struct Pipeline {
    decoder: Child,
    player: Child,
    tx: Option<SyncSender<Vec<u8>>>,
    writer: Option<JoinHandle<()>>,
}

impl Pipeline {
    fn stop(mut self) {
        drop(self.tx.take());
        let _ = self.decoder.kill();
        let _ = self.player.kill();
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
        let _ = self.decoder.wait();
        let _ = self.player.wait();
    }
}

pub(crate) struct AudioOutput {
    ffmpeg: String,
    tools: AudioTools,
    loopback: Option<Child>,
    pipeline: Option<Pipeline>,
    config: Option<AacConfig>,
}

fn loopback_args() -> Vec<String> {
    vec![
        "-m".into(),
        "[ FL FR ]".into(),
        "--capture-props".into(),
        format!(
            "media.class=Audio/Sink node.name={MIC_INPUT_NAME} node.virtual=true \
             node.description=\"{MIC_DESCRIPTION} (entrada)\""
        ),
        "--playback-props".into(),
        format!(
            "media.class=Audio/Source node.name={MIC_NAME} node.virtual=true \
             node.description=\"{MIC_DESCRIPTION}\""
        ),
    ]
}

impl AudioOutput {
    pub(crate) fn new(ffmpeg: &str, tools: AudioTools) -> Self {
        Self {
            ffmpeg: ffmpeg.to_string(),
            tools,
            loopback: None,
            pipeline: None,
            config: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn has_source(&self) -> bool {
        self.loopback.is_some()
    }

    pub(crate) fn is_playing(&self) -> bool {
        self.pipeline.is_some()
    }

    pub(crate) fn start_source(&mut self) -> Result<(), String> {
        if self.loopback.is_some() {
            return Ok(());
        }
        let mut child = Command::new(&self.tools.pw_loopback)
            .args(loopback_args())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                format!(
                    "Não consegui criar o microfone virtual ({e}). O PipeWire está instalado \
                     e rodando?"
                )
            })?;
        thread::sleep(Duration::from_millis(250));
        if let Ok(Some(status)) = child.try_wait() {
            let detalhe = child
                .stderr
                .take()
                .and_then(|e| BufReader::new(e).lines().map_while(Result::ok).last())
                .unwrap_or_else(|| format!("saiu com {status}"));
            return Err(format!(
                "Não consegui criar o microfone virtual ({detalhe}). O PipeWire está rodando \
                 e este app tem acesso a ele?"
            ));
        }
        self.loopback = Some(child);
        Ok(())
    }

    pub(crate) fn set_config(&mut self, asc: &[u8]) -> Result<(), String> {
        let Some(config) = AacConfig::from_audio_specific_config(asc) else {
            return Err("O celular enviou uma configuração de áudio que não entendi.".into());
        };
        if self.config == Some(config) && self.pipeline.is_some() {
            return Ok(());
        }
        self.stop_pipeline();
        self.config = Some(config);
        if self.loopback.is_none() {
            return Ok(());
        }
        self.start_pipeline()
    }

    fn start_pipeline(&mut self) -> Result<(), String> {
        let mut decoder = Command::new(&self.ffmpeg)
            .args(["-hide_banner", "-loglevel", "error"])
            .args(["-fflags", "nobuffer", "-flags", "low_delay"])
            .args(["-probesize", "32", "-analyzeduration", "0"])
            .args(["-f", "aac", "-i", "pipe:0"])
            .args(["-f", "s16le", "-ar", OUTPUT_RATE, "-ac", "2", "pipe:1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Não consegui iniciar o ffmpeg para o áudio ({e})."))?;
        let (Some(stdin), Some(stdout)) = (decoder.stdin.take(), decoder.stdout.take()) else {
            let _ = decoder.kill();
            return Err("Não consegui ligar o ffmpeg ao áudio.".into());
        };
        let player = Command::new(&self.tools.pw_cat)
            .args(["--playback", "--raw"])
            .args(["--rate", OUTPUT_RATE, "--channels", "2", "--format", "s16"])
            .args(["--target", MIC_INPUT_NAME, "--latency", "40ms", "-"])
            .stdin(Stdio::from(stdout))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let player = match player {
            Ok(p) => p,
            Err(e) => {
                let _ = decoder.kill();
                let _ = decoder.wait();
                return Err(format!(
                    "Não consegui enviar o áudio ao microfone virtual ({e})."
                ));
            }
        };
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(QUEUE_FRAMES);
        let writer = thread::spawn(move || write_loop(stdin, rx));
        self.pipeline = Some(Pipeline {
            decoder,
            player,
            tx: Some(tx),
            writer: Some(writer),
        });
        Ok(())
    }

    pub(crate) fn write(&mut self, payload: &[u8]) -> Result<(), String> {
        let (Some(pipeline), Some(config)) = (&self.pipeline, self.config) else {
            return Ok(());
        };
        let Some(header) = config.adts_header(payload.len()) else {
            return Ok(());
        };
        let mut frame = Vec::with_capacity(header.len() + payload.len());
        frame.extend_from_slice(&header);
        frame.extend_from_slice(payload);
        let result = match pipeline.tx.as_ref() {
            Some(tx) => tx.try_send(frame),
            None => return Ok(()),
        };
        match result {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Ok(()),
            Err(TrySendError::Disconnected(_)) => {
                self.stop_pipeline();
                Err(
                    "O áudio do celular parou de chegar ao microfone virtual. Desligue e \
                     ligue o microfone de novo."
                        .into(),
                )
            }
        }
    }

    pub(crate) fn stop_pipeline(&mut self) {
        if let Some(p) = self.pipeline.take() {
            p.stop();
        }
        self.config = None;
    }

    pub(crate) fn finish(&mut self) {
        self.stop_pipeline();
        if let Some(mut child) = self.loopback.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for AudioOutput {
    fn drop(&mut self) {
        self.finish();
    }
}

fn write_loop(mut stdin: ChildStdin, rx: mpsc::Receiver<Vec<u8>>) {
    while let Ok(frame) = rx.recv() {
        if stdin.write_all(&frame).is_err() {
            break;
        }
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    fn script(dir: &Path, nome: &str, corpo: &str) -> String {
        let caminho = dir.join(nome);
        fs::write(&caminho, format!("#!/bin/sh\n{corpo}\n")).unwrap();
        fs::set_permissions(&caminho, fs::Permissions::from_mode(0o755)).unwrap();
        caminho.to_string_lossy().into_owned()
    }

    fn montar(dir: &Path) -> (AudioOutput, std::path::PathBuf) {
        let saida = dir.join("saida.bin");
        let ffmpeg = script(dir, "ffmpeg", "exec cat");
        let pw_cat = script(dir, "pw-cat", &format!("exec cat > {}", saida.display()));
        let pw_loopback = script(dir, "pw-loopback", "exec sleep 30");
        (
            AudioOutput::new(
                &ffmpeg,
                AudioTools {
                    pw_loopback,
                    pw_cat,
                },
            ),
            saida,
        )
    }

    fn pasta(nome: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("cdc-audio-{nome}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn embrulha_os_frames_em_adts_e_entrega_ao_player() {
        let dir = pasta("adts");
        let (mut audio, saida) = montar(&dir);
        audio.start_source().unwrap();
        audio.set_config(&[0x11, 0x90]).unwrap();
        assert!(audio.is_playing());
        audio.write(&[1, 2, 3]).unwrap();
        audio.write(&[9; 10]).unwrap();
        thread::sleep(Duration::from_millis(300));
        audio.finish();
        let bytes = fs::read(&saida).unwrap();
        let config = AacConfig::from_audio_specific_config(&[0x11, 0x90]).unwrap();
        let mut esperado = Vec::new();
        esperado.extend_from_slice(&config.adts_header(3).unwrap());
        esperado.extend_from_slice(&[1, 2, 3]);
        esperado.extend_from_slice(&config.adts_header(10).unwrap());
        esperado.extend_from_slice(&[9; 10]);
        assert_eq!(bytes, esperado);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sem_microfone_virtual_o_audio_e_ignorado() {
        let dir = pasta("sem-fonte");
        let (mut audio, saida) = montar(&dir);
        audio.set_config(&[0x11, 0x90]).unwrap();
        assert!(!audio.is_playing());
        audio.write(&[1, 2, 3]).unwrap();
        audio.finish();
        assert!(!saida.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn configuracao_invalida_vira_erro_sem_derrubar_nada() {
        let dir = pasta("cfg-ruim");
        let (mut audio, _) = montar(&dir);
        audio.start_source().unwrap();
        assert!(audio.set_config(&[0x00]).is_err());
        assert!(!audio.is_playing());
        assert!(audio.has_source());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parar_o_audio_mantem_o_microfone_virtual() {
        let dir = pasta("parar");
        let (mut audio, _) = montar(&dir);
        audio.start_source().unwrap();
        audio.set_config(&[0x11, 0x90]).unwrap();
        audio.stop_pipeline();
        assert!(!audio.is_playing());
        assert!(audio.has_source());
        audio.set_config(&[0x11, 0x90]).unwrap();
        assert!(audio.is_playing());
        audio.finish();
        assert!(!audio.has_source());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn programa_inexistente_vira_mensagem_clara() {
        let mut audio = AudioOutput::new(
            "ffmpeg",
            AudioTools {
                pw_loopback: "/nao/existe/pw-loopback".into(),
                pw_cat: "pw-cat".into(),
            },
        );
        let erro = audio.start_source().unwrap_err();
        assert!(erro.contains("microfone virtual"), "{erro}");
        assert!(!audio.has_source());
    }

    #[test]
    fn microfone_virtual_que_sai_na_hora_e_reportado() {
        let dir = pasta("sai");
        let pw_loopback = script(&dir, "pw-loopback", "echo 'não conectou' >&2; exit 1");
        let mut audio = AudioOutput::new(
            "ffmpeg",
            AudioTools {
                pw_loopback,
                pw_cat: "pw-cat".into(),
            },
        );
        let erro = audio.start_source().unwrap_err();
        assert!(erro.contains("não conectou"), "{erro}");
        let _ = fs::remove_dir_all(&dir);
    }
}
