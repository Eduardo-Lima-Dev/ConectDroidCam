pub const ADTS_HEADER_LEN: usize = 7;

const SAMPLE_RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AacConfig {
    pub object_type: u8,
    pub sample_rate_index: u8,
    pub channels: u8,
}

impl AacConfig {
    pub fn from_audio_specific_config(asc: &[u8]) -> Option<Self> {
        let [a, b, ..] = *asc else {
            return None;
        };
        let object_type = a >> 3;
        let sample_rate_index = ((a & 0x07) << 1) | (b >> 7);
        let channels = (b >> 3) & 0x0F;
        if !(1..=4).contains(&object_type)
            || usize::from(sample_rate_index) >= SAMPLE_RATES.len()
            || !(1..=7).contains(&channels)
        {
            return None;
        }
        Some(Self {
            object_type,
            sample_rate_index,
            channels,
        })
    }

    pub fn to_audio_specific_config(self) -> [u8; 2] {
        [
            (self.object_type << 3) | (self.sample_rate_index >> 1),
            ((self.sample_rate_index & 1) << 7) | (self.channels << 3),
        ]
    }

    pub fn sample_rate(self) -> u32 {
        SAMPLE_RATES[usize::from(self.sample_rate_index)]
    }

    pub fn adts_header(self, payload_len: usize) -> Option<[u8; ADTS_HEADER_LEN]> {
        let total = payload_len.checked_add(ADTS_HEADER_LEN)?;
        if total >= 1 << 13 {
            return None;
        }
        let total = total as u32;
        Some([
            0xFF,
            0xF1,
            ((self.object_type - 1) << 6)
                | (self.sample_rate_index << 2)
                | ((self.channels >> 2) & 1),
            ((self.channels & 3) << 6) | ((total >> 11) & 3) as u8,
            ((total >> 3) & 0xFF) as u8,
            (((total & 7) << 5) | 0x1F) as u8,
            0xFC,
        ])
    }

    pub fn parse_adts_header(header: &[u8]) -> Option<(Self, usize)> {
        let h: &[u8; ADTS_HEADER_LEN] = header.get(..ADTS_HEADER_LEN)?.try_into().ok()?;
        if h[0] != 0xFF || h[1] & 0xF6 != 0xF0 {
            return None;
        }
        let object_type = ((h[2] >> 6) & 3) + 1;
        let sample_rate_index = (h[2] >> 2) & 0x0F;
        let channels = ((h[2] & 1) << 2) | (h[3] >> 6);
        let total =
            (usize::from(h[3] & 3) << 11) | (usize::from(h[4]) << 3) | usize::from(h[5] >> 5);
        let protection_absent = h[1] & 1 == 1;
        let cabecalho = if protection_absent {
            ADTS_HEADER_LEN
        } else {
            ADTS_HEADER_LEN + 2
        };
        if total < cabecalho {
            return None;
        }
        let config = Self {
            object_type,
            sample_rate_index,
            channels,
        };
        AacConfig::from_audio_specific_config(&config.to_audio_specific_config())?;
        Some((config, total))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_a_configuracao_aac_lc_48k_estereo() {
        let c = AacConfig::from_audio_specific_config(&[0x11, 0x90]).unwrap();
        assert_eq!(
            c,
            AacConfig {
                object_type: 2,
                sample_rate_index: 3,
                channels: 2
            }
        );
        assert_eq!(c.sample_rate(), 48000);
        assert_eq!(c.to_audio_specific_config(), [0x11, 0x90]);
    }

    #[test]
    fn le_a_configuracao_aac_lc_44k_mono() {
        let c = AacConfig::from_audio_specific_config(&[0x12, 0x08]).unwrap();
        assert_eq!((c.object_type, c.sample_rate(), c.channels), (2, 44100, 1));
    }

    #[test]
    fn recusa_configuracao_invalida() {
        assert!(AacConfig::from_audio_specific_config(&[]).is_none());
        assert!(AacConfig::from_audio_specific_config(&[0x11]).is_none());
        assert!(AacConfig::from_audio_specific_config(&[0x00, 0x90]).is_none());
        assert!(AacConfig::from_audio_specific_config(&[0x17, 0x90]).is_none());
        assert!(AacConfig::from_audio_specific_config(&[0x11, 0x00]).is_none());
    }

    #[test]
    fn cabecalho_adts_conhecido() {
        let c = AacConfig::from_audio_specific_config(&[0x11, 0x90]).unwrap();
        assert_eq!(
            c.adts_header(100).unwrap(),
            [0xFF, 0xF1, 0x4C, 0x80, 0x0D, 0x7F, 0xFC]
        );
    }

    #[test]
    fn cabecalho_adts_ida_e_volta() {
        let c = AacConfig::from_audio_specific_config(&[0x11, 0x90]).unwrap();
        for tamanho in [0usize, 1, 100, 2047, 8000] {
            let h = c.adts_header(tamanho).unwrap();
            let (volta, total) = AacConfig::parse_adts_header(&h).unwrap();
            assert_eq!(volta, c);
            assert_eq!(total, tamanho + ADTS_HEADER_LEN);
        }
    }

    #[test]
    fn frame_grande_demais_nao_cabe_no_adts() {
        let c = AacConfig::from_audio_specific_config(&[0x11, 0x90]).unwrap();
        assert!(c.adts_header(8192 - ADTS_HEADER_LEN).is_none());
        assert!(c.adts_header(8192 - ADTS_HEADER_LEN - 1).is_some());
    }

    #[test]
    fn cabecalho_sem_sincronia_e_recusado() {
        assert!(AacConfig::parse_adts_header(&[0; 7]).is_none());
        assert!(AacConfig::parse_adts_header(&[0xFF, 0xF1]).is_none());
    }
}
