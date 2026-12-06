use crate::state::SharedState;
use rustfft::{num_complex::Complex, FftPlanner};
use std::f32::consts::PI;
use std::thread;
use std::time::Duration;
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, WAVEFORMATEX,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
};

pub fn spawn_audio_thread(state: SharedState) {
    thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        // Try true WASAPI loopback FFT first; fall back to peak meter if unavailable
        if run_wasapi_fft_loop(state.clone()).is_err() {
            run_peak_meter_fallback(state);
        }
    });
}

fn run_wasapi_fft_loop(state: SharedState) -> windows::core::Result<()> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let audio_client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;

        let mix_fmt_ptr = audio_client.GetMixFormat()?;
        let mix_fmt: WAVEFORMATEX = *mix_fmt_ptr;
        let sample_rate = mix_fmt.nSamplesPerSec.max(44100) as f32;
        let channels = mix_fmt.nChannels.max(1) as usize;
        let bits_per_sample = mix_fmt.wBitsPerSample;

        // 50ms buffer duration in 100-ns units
        let hns_duration: i64 = 500_000;
        let init_res = audio_client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK,
            hns_duration,
            0,
            mix_fmt_ptr,
            None,
        );
        CoTaskMemFree(Some(mix_fmt_ptr as *const _));
        init_res?;

        let capture_client: IAudioCaptureClient = audio_client.GetService()?;
        audio_client.Start()?;

        const FFT_SIZE: usize = 512;
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);
        let hann: Vec<f32> = (0..FFT_SIZE)
            .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / (FFT_SIZE as f32 - 1.0)).cos()))
            .collect();

        let mut ring = vec![0.0f32; FFT_SIZE];
        let mut ring_pos = 0usize;
        let mut buffer = vec![Complex::new(0.0f32, 0.0f32); FFT_SIZE];
        let mut smooth_bands = [0.05f64; 8];
        let mut cur_peak = 0.0f64;
        let mut rolling_rms = 0.18f64;

        // 8 frequency bands in Hz: Sub-Bass, Kick Bass, Low-Mid, Vocal Mid, Upper-Mid, Presence, Brilliance, Air
        let band_edges: [(f32, f32); 8] = [
            (20.0, 65.0),
            (65.0, 160.0),
            (160.0, 400.0),
            (400.0, 1000.0),
            (1000.0, 2500.0),
            (2500.0, 5000.0),
            (5000.0, 10000.0),
            (10000.0, 20000.0),
        ];
        let bin_hz = sample_rate / FFT_SIZE as f32;

        loop {
            let (is_playing, norm_on) = {
                let st = state.lock().unwrap();
                (st.is_playing, st.audio_norm)
            };

            if !is_playing {
                // Drain packets silently and sleep
                while let Ok(pkt) = capture_client.GetNextPacketSize() {
                    if pkt == 0 {
                        break;
                    }
                    let mut data_ptr = std::ptr::null_mut();
                    let mut frames = 0u32;
                    let mut flags = 0u32;
                    if capture_client
                        .GetBuffer(&mut data_ptr, &mut frames, &mut flags, None, None)
                        .is_ok()
                    {
                        let _ = capture_client.ReleaseBuffer(frames);
                    } else {
                        break;
                    }
                }
                for b in smooth_bands.iter_mut() {
                    *b = (*b * 0.72 + 0.05 * 0.28).max(0.05);
                }
                cur_peak *= 0.7;
                {
                    let mut st = state.lock().unwrap();
                    st.audio_peak = (cur_peak * 1000.0).round() / 1000.0;
                    st.fft_bands = smooth_bands;
                }
                thread::sleep(Duration::from_millis(260));
                continue;
            }

            let mut frame_peak = 0.0f32;
            let mut got_audio = false;

            while let Ok(pkt_len) = capture_client.GetNextPacketSize() {
                if pkt_len == 0 {
                    break;
                }
                let mut data_ptr = std::ptr::null_mut();
                let mut num_frames = 0u32;
                let mut flags = 0u32;
                if capture_client
                    .GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
                    .is_ok()
                {
                    got_audio = true;
                    let silent = (flags & 0x2) != 0; // AUDCLNT_BUFFERFLAGS_SILENT
                    if !silent && !data_ptr.is_null() && num_frames > 0 {
                        if bits_per_sample == 32 {
                            let samples = std::slice::from_raw_parts(
                                data_ptr as *const f32,
                                num_frames as usize * channels,
                            );
                            for f in 0..num_frames as usize {
                                let mut mono = 0.0f32;
                                for c in 0..channels {
                                    mono += samples[f * channels + c];
                                }
                                mono /= channels as f32;
                                let abs_v = mono.abs();
                                if abs_v > frame_peak {
                                    frame_peak = abs_v;
                                }
                                ring[ring_pos] = mono;
                                ring_pos = (ring_pos + 1) % FFT_SIZE;
                            }
                        } else if bits_per_sample == 16 {
                            let samples = std::slice::from_raw_parts(
                                data_ptr as *const i16,
                                num_frames as usize * channels,
                            );
                            for f in 0..num_frames as usize {
                                let mut mono = 0.0f32;
                                for c in 0..channels {
                                    mono += samples[f * channels + c] as f32 / 32768.0;
                                }
                                mono /= channels as f32;
                                let abs_v = mono.abs();
                                if abs_v > frame_peak {
                                    frame_peak = abs_v;
                                }
                                ring[ring_pos] = mono;
                                ring_pos = (ring_pos + 1) % FFT_SIZE;
                            }
                        }
                    }
                    let _ = capture_client.ReleaseBuffer(num_frames);
                } else {
                    break;
                }
            }

            if got_audio {
                let raw_peak = frame_peak as f64;
                let gain = if norm_on && raw_peak > 0.004 {
                    let rate = if raw_peak > rolling_rms { 0.08 } else { 0.015 };
                    rolling_rms = rolling_rms * (1.0 - rate) + raw_peak * rate;
                    (0.42 / rolling_rms.max(0.035)).clamp(0.75, 3.2)
                } else {
                    1.55
                };
                let target_peak = (raw_peak * gain).powf(0.85).min(1.0);
                cur_peak = if target_peak > cur_peak {
                    target_peak
                } else {
                    cur_peak * 0.72 + target_peak * 0.28
                };

                // Run real 512-point FFT on Hann-windowed loopback buffer
                for i in 0..FFT_SIZE {
                    let s = ring[(ring_pos + i) % FFT_SIZE];
                    buffer[i] = Complex::new(s * hann[i], 0.0);
                }
                fft.process(&mut buffer);

                let half = FFT_SIZE / 2;
                let mut raw_bands = [0.05f64; 8];
                for (b_idx, &(f_lo, f_hi)) in band_edges.iter().enumerate() {
                    let lo_bin = ((f_lo / bin_hz).floor() as usize).clamp(1, half - 1);
                    let hi_bin = ((f_hi / bin_hz).ceil() as usize).clamp(lo_bin, half - 1);
                    let mut sum_mag = 0.0f64;
                    let mut max_mag = 0.0f64;
                    let count = (hi_bin - lo_bin + 1) as f64;
                    for bin in lo_bin..=hi_bin {
                        let mag = (buffer[bin].norm() as f64) / (FFT_SIZE as f64 * 0.28);
                        sum_mag += mag;
                        if mag > max_mag {
                            max_mag = mag;
                        }
                    }
                    let avg_mag = sum_mag / count;
                    // Blend peak + average for punchy kick/bass response
                    let energy = (avg_mag * 0.45 + max_mag * 0.55) * gain;
                    let weight = match b_idx {
                        0 => 1.35, // Sub-bass punch
                        1 => 1.25, // Kick bass
                        2 => 1.05,
                        3 => 1.0,
                        4 => 1.1,
                        5 => 1.25,
                        6 => 1.4,
                        _ => 1.5,
                    };
                    raw_bands[b_idx] = (energy * weight).powf(0.75).clamp(0.05, 1.0);
                }

                for i in 0..8 {
                    let attack = if raw_bands[i] > smooth_bands[i] { 0.65 } else { 0.24 };
                    let v = smooth_bands[i] * (1.0 - attack) + raw_bands[i] * attack;
                    smooth_bands[i] = (v * 1000.0).round() / 1000.0;
                }

                {
                    let mut st = state.lock().unwrap();
                    st.audio_peak = (cur_peak * 1000.0).round() / 1000.0;
                    st.fft_bands = smooth_bands;
                }
            }

            thread::sleep(Duration::from_millis(22));
        }
    }
}

fn run_peak_meter_fallback(state: SharedState) {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            match CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) {
                Ok(e) => e,
                Err(_) => return,
            };
        let device = match enumerator.GetDefaultAudioEndpoint(eRender, eConsole) {
            Ok(d) => d,
            Err(_) => return,
        };
        let meter: IAudioMeterInformation = match device.Activate(CLSCTX_ALL, None) {
            Ok(m) => m,
            Err(_) => return,
        };
        let mut smooth_bands = [0.05f64; 8];
        let mut cur_peak = 0.0f64;
        loop {
            let playing = state.lock().unwrap().is_playing;
            if !playing {
                thread::sleep(Duration::from_millis(300));
                continue;
            }
            if let Ok(val) = meter.GetPeakValue() {
                let p = (val as f64 * 1.65).min(1.0);
                cur_peak = if p > cur_peak { p } else { cur_peak * 0.75 + p * 0.25 };
                for i in 0..8 {
                    let target = (cur_peak * (1.12 - i as f64 * 0.05)).clamp(0.05, 1.0);
                    smooth_bands[i] = ((smooth_bands[i] * 0.6 + target * 0.4) * 1000.0).round() / 1000.0;
                }
                let mut st = state.lock().unwrap();
                st.audio_peak = (cur_peak * 1000.0).round() / 1000.0;
                st.fft_bands = smooth_bands;
            }
            thread::sleep(Duration::from_millis(28));
        }
    }
}
