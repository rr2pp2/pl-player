//! 仮想ケーブルの遅れの調べ（テストのときだけ。2026-12 の見直し。アプリには入らない）。
//!
//! - `endpoint_info`（音は出ない）：名前に `PL_LATENCY_INFO`（既定 `CABLE`）を含むデバイスの、共有モードの形式・周期・
//!   今そのデバイスを開いているアプリ（プロセス ID と状態）を出す
//! - `hold`：指定したデバイスを、何も鳴らさない流れで開いたままにする（出力は無音を書き、録音は捨てる）。
//!   `run::tests::diagnose` が `PL_LATENCY_HOLD` で使う。「共有モードのデバイスは、最初のアプリが開いたときに動き出し、
//!   最後のアプリが閉じるまで動き続ける。遅れはその動き出した時刻の組み合わせで決まる」という見立てを確かめるため

use cpal::traits::{DeviceTrait, StreamTrait};

use crate::audio::devices;

/// 名前の一部 `spec` に1つだけ当たるデバイスを開いたままにする（出力・録音のどちらでも）。返した流れを落とすと手放す
pub fn hold(spec: &str) -> cpal::Stream {
    let low = spec.to_lowercase();
    let outs: Vec<_> = devices::list_output_devices().into_iter().filter(|d| d.name.to_lowercase().contains(&low)).collect();
    let ins: Vec<_> = devices::list_input_devices().into_iter().filter(|d| d.name.to_lowercase().contains(&low)).collect();
    assert!(outs.len() + ins.len() == 1, "PL_LATENCY_HOLD の「{spec}」が {} 個に当たった（1つに決まる名前の一部にする）", outs.len() + ins.len());
    let err = |e: cpal::Error| eprintln!("開いたままにする流れのエラー：{e}");
    let stream = if let Some(d) = outs.first() {
        let dev = devices::find_output(Some(&d.id)).expect("出力が見つからない");
        let sup = dev.default_output_config().expect("出力の形式");
        let config = cpal::StreamConfig { channels: sup.channels(), sample_rate: sup.sample_rate(), buffer_size: cpal::BufferSize::Default };
        // 形式は F32 を前提にする（作者の機器は全部 F32。違えば止まる）
        assert_eq!(sup.sample_format(), cpal::SampleFormat::F32, "F32 でない出力は、この調べでは開かない");
        dev.build_output_stream::<f32, _, _>(config, |data: &mut [f32], _| data.fill(0.0), err, None).expect("出力を開けない")
    } else {
        let d = &ins[0];
        let dev = devices::find_input(&d.id).expect("録音デバイスが見つからない");
        let sup = dev.default_input_config().expect("録音の形式");
        let config = cpal::StreamConfig { channels: sup.channels(), sample_rate: sup.sample_rate(), buffer_size: cpal::BufferSize::Default };
        assert_eq!(sup.sample_format(), cpal::SampleFormat::F32, "F32 でない録音デバイスは、この調べでは開かない");
        dev.build_input_stream::<f32, _, _>(config, |_: &[f32], _| {}, err, None).expect("録音デバイスを開けない")
    };
    stream.play().expect("開いたままにする流れを動かせない");
    stream
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::PCWSTR;
    use windows::Win32::Media::Audio::{
        AudioSessionStateActive, AudioSessionStateExpired, AudioSessionStateInactive, IAudioClient, IAudioClient3, IAudioSessionControl2,
        IAudioSessionManager2, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED};
    use windows::core::Interface;

    /// 共有モードの形式・周期・開いているアプリ（音は出ない）：
    ///
    /// ```text
    /// cd src-tauri
    /// cargo test --lib audio::latency::probe::tests::endpoint_info -- --ignored --exact --nocapture
    /// ```
    #[test]
    #[ignore]
    fn endpoint_info() {
        let filter = std::env::var("PL_LATENCY_INFO").ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| "CABLE".into()).to_lowercase();
        let mut list: Vec<(&str, devices::DeviceInfo)> = devices::list_output_devices().into_iter().map(|d| ("出力", d)).collect();
        list.extend(devices::list_input_devices().into_iter().map(|d| ("録音", d)));
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).expect("IMMDeviceEnumerator");
            for (flow, d) in list.iter().filter(|(_, d)| d.name.to_lowercase().contains(&filter)) {
                let raw = d.id.strip_prefix("wasapi:").unwrap_or(&d.id);
                let wide: Vec<u16> = raw.encode_utf16().chain(Some(0)).collect();
                let Ok(dev) = en.GetDevice(PCWSTR(wide.as_ptr())) else {
                    println!("{flow} {}：IMMDevice が取れない", d.name);
                    continue;
                };
                println!("== {flow}：{}", d.name);
                if let Ok(client) = dev.Activate::<IAudioClient>(CLSCTX_ALL, None) {
                    if let Ok(fmt) = client.GetMixFormat() {
                        let f: &WAVEFORMATEX = &*fmt;
                        let (rate, ch, bits, tag) = (f.nSamplesPerSec, f.nChannels, f.wBitsPerSample, f.wFormatTag);
                        println!("  共有モードの形式：{rate} Hz・{ch} ch・{bits} bit（tag {tag}）");
                        let mut def = 0i64;
                        let mut min = 0i64;
                        if client.GetDevicePeriod(Some(&mut def), Some(&mut min)).is_ok() {
                            println!("  周期：既定 {:.2} ms・最小 {:.2} ms", def as f64 / 1e4, min as f64 / 1e4);
                        }
                        if let Ok(c3) = client.cast::<IAudioClient3>() {
                            let mut pf: *mut WAVEFORMATEX = std::ptr::null_mut();
                            let mut cur = 0u32;
                            if c3.GetCurrentSharedModeEnginePeriod(&mut pf, &mut cur).is_ok() {
                                println!("  今のエンジンの周期：{cur} フレーム（{:.2} ms）", cur as f64 * 1000.0 / rate.max(1) as f64);
                                CoTaskMemFree(Some(pf as _));
                            }
                        }
                        CoTaskMemFree(Some(fmt as _));
                    }
                }
                match dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None).and_then(|m| m.GetSessionEnumerator()) {
                    Ok(e) => {
                        let n = e.GetCount().unwrap_or(0);
                        for i in 0..n {
                            let Ok(c) = e.GetSession(i) else { continue };
                            let Ok(c2) = c.cast::<IAudioSessionControl2>() else { continue };
                            let pid = c2.GetProcessId().unwrap_or(0);
                            let st = match c.GetState() {
                                Ok(s) if s == AudioSessionStateActive => "動いている",
                                Ok(s) if s == AudioSessionStateInactive => "開いているが止まっている",
                                Ok(s) if s == AudioSessionStateExpired => "終わった",
                                _ => "不明",
                            };
                            println!("  セッション：プロセス {pid}・{st}");
                        }
                        if n == 0 {
                            println!("  セッション：なし");
                        }
                    }
                    Err(e) => println!("  セッションが取れない：{e}"),
                }
            }
        }
    }
}
