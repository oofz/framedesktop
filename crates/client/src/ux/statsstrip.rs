//! Compact stream strip. One tonal surface, two lines of type, drawn into
//! the stats region of the UI texture. The quad under the screen samples
//! that region; the desktop picture is a different quad.

use super::m3;
use super::paint::Painter;
use crate::streamstats::Strip;

const STYLE: m3::TypeStyle = m3::LABEL_LARGE;
const PAD: f32 = 16.0;

pub fn render(p: &mut Painter, strip: &Strip) {
    let pal = p.palette;
    let (w, h) = (p.width(), p.height());
    p.round_rect(0.0, 0.0, w, h, m3::SHAPE_L, pal.surface_container, 1.0);
    let max_w = (w - PAD * 2.0).max(1.0);
    let one = p.fit(STYLE, &strip.line_one(), max_w);
    let two = p.fit(STYLE, &strip.line_two(), max_w);
    p.text_mid(PAD, h * 0.34, STYLE, &one, pal.on_surface);
    p.text_mid(PAD, h * 0.70, STYLE, &two, pal.on_surface);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::streamstats::{Local, Track};
    use crate::ux::canvas::Canvas;
    use crate::ux::m3::PX_PER_DP;
    use crate::ux::paint::Region;
    use crate::ux::statsplace::{HEIGHT_DP, WIDTH_DP};
    use framedesktop_protocol::CODEC_HEVC;

    #[test]
    fn the_strip_is_a_tonal_surface_and_the_numbers_fit() {
        let mut track = Track::default();
        let local = Local { codec: CODEC_HEVC, decoded_fps: 144, decode_ms: 4.0, cap_mbps: Some(160) };
        let a = "cmd=stats;game=0;frames_sent=0 bytes=0 nacks=0 client_lost=0 client_decoded=0 decode_ms_max=1.0 cap=160000000 capture_us=12000";
        track.observe(true, a, 0, local);
        let b = "cmd=stats;game=0;frames_sent=144 bytes=20000000 nacks=999 client_lost=0 client_decoded=144 decode_ms_max=16.0 cap=160000000 capture_us=12400";
        let strip = track.observe(true, b, 1_000, local);
        let w = (WIDTH_DP * PX_PER_DP).round() as i32;
        let h = (HEIGHT_DP * PX_PER_DP).round() as i32;
        let mut px = vec![0u8; w as usize * h as usize * 4];
        let mut canvas = Canvas::new(&mut px, w as usize, h as usize);
        let region = Region { x: 0, y: 0, w, h };
        let mut painter = Painter::new(&mut canvas, region, PX_PER_DP);
        let room = painter.width() - PAD * 2.0;
        assert!(painter.text_width(STYLE, &strip.line_one()) <= room, "{}", strip.line_one());
        assert!(painter.text_width(STYLE, &strip.line_two()) <= room, "{}", strip.line_two());
        render(&mut painter, &strip);
        let mid = ((h as usize / 2) * w as usize + w as usize / 2) * 4;
        assert_eq!(&px[mid..mid + 3], &m3::SURFACE_CONTAINER);
        assert_eq!(px[mid + 3], 255);
    }
}
