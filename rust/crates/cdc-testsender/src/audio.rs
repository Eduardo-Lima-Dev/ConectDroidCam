use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use cdc_protocol::{ADTS_HEADER_LEN, AacConfig, Frame, FrameType};

use crate::SenderError;

#[derive(Default)]
pub struct AdtsSplitter {
    buf: Vec<u8>,
}

impl AdtsSplitter {
    pub fn push(&mut self, data: &[u8]) -> Vec<(AacConfig, Vec<u8>)> {
        self.buf.extend_from_slice(data);
        let mut frames = Vec::new();
        loop {
            if self.buf.len() < ADTS_HEADER_LEN {
                break;
            }
            let Some((config, total)) = AacConfig::parse_adts_header(&self.buf) else {
                self.buf.remove(0);
                continue;
            };
            if self.buf.len() < total {
                break;
            }
            frames.push((config, self.buf[ADTS_HEADER_LEN..total].to_vec()));
            self.buf.drain(..total);
        }
        frames
    }
}

pub struct ToneSender {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

impl ToneSender {
    pub fn start(ffmpeg: &str, socket: Arc<Mutex<TcpStream>>) -> Result<Self, SenderError> {
        let mut child = Command::new(ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-re"])
            .args(["-f", "lavfi", "-i", "sine=frequency=1000:sample_rate=48000"])
            .args([
                "-ac", "1", "-c:a", "aac", "-b:a", "64k", "-f", "adts", "pipe:1",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(SenderError::Ffmpeg)?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| SenderError::Ffmpeg(std::io::Error::other("sem saída do ffmpeg")))?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            let inicio = Instant::now();
            let mut splitter = AdtsSplitter::default();
            let mut enviou_config = false;
            let mut chunk = [0u8; 4096];
            while !flag.load(Ordering::SeqCst) {
                let Ok(n) = stdout.read(&mut chunk) else {
                    break;
                };
                if n == 0 {
                    break;
                }
                for (config, payload) in splitter.push(&chunk[..n]) {
                    let pts = inicio.elapsed().as_micros() as u64;
                    let mut quadros = Vec::new();
                    if !enviou_config {
                        enviou_config = true;
                        quadros.push(Frame::new(
                            FrameType::AudioConfig,
                            0,
                            pts,
                            config.to_audio_specific_config().to_vec(),
                        ));
                    }
                    quadros.push(Frame::new(FrameType::Audio, 0, pts, payload));
                    let Ok(mut socket) = socket.lock() else {
                        return;
                    };
                    for quadro in quadros {
                        if quadro.write_to(&mut *socket).is_err() || socket.flush().is_err() {
                            return;
                        }
                    }
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        });
        Ok(Self { stop, handle })
    }

    pub fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.handle.join();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn quadro(config: AacConfig, payload: &[u8]) -> Vec<u8> {
        let mut v = config.adts_header(payload.len()).unwrap().to_vec();
        v.extend_from_slice(payload);
        v
    }

    #[test]
    fn separa_frames_adts_inclusive_chegando_aos_pedacos() {
        let c = AacConfig::from_audio_specific_config(&[0x12, 0x08]).unwrap();
        let fluxo = [quadro(c, &[1; 30]), quadro(c, &[2; 5])].concat();
        let mut s = AdtsSplitter::default();
        let mut obtidos = Vec::new();
        for pedaco in fluxo.chunks(3) {
            obtidos.extend(s.push(pedaco));
        }
        assert_eq!(obtidos, vec![(c, vec![1; 30]), (c, vec![2; 5])]);
    }

    #[test]
    fn lixo_no_comeco_e_descartado() {
        let c = AacConfig::from_audio_specific_config(&[0x11, 0x90]).unwrap();
        let mut s = AdtsSplitter::default();
        let obtidos = s.push(&[vec![0, 1, 2], quadro(c, &[7; 8])].concat());
        assert_eq!(obtidos, vec![(c, vec![7; 8])]);
    }
}
