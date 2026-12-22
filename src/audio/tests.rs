use super::*;
use futures::StreamExt;

#[tokio::test]
async fn mock_retains_capture_during_barge_in_and_allows_replay() {
    let audio = MockAudio::new();
    let mut capture = audio.capture_16k();
    audio.push_capture(vec![123, -123]).unwrap();
    audio.play_24k(vec![]).await.unwrap();
    assert!(!audio.is_playing());
    audio.play_24k(vec![100, -100]).await.unwrap();
    audio.play_24k(vec![0]).await.unwrap();
    assert_eq!(audio.playback(), [vec![100, -100], vec![0]]);
    assert!(audio.is_playing());
    let stale = audio.play_24k(vec![10]);
    audio.flush_playback().await.unwrap();
    stale.await.unwrap();
    assert_eq!(audio.flush_count(), 1);
    assert!(!audio.is_playing());
    assert!(audio.playback().is_empty());
    assert_eq!(capture.next().await.unwrap().unwrap(), [123, -123]);
    audio.play_24k(vec![2]).await.unwrap();
    assert_eq!(audio.take_playback(), [vec![2]]);
    assert!(!audio.is_playing());
    drop(capture);
    assert!(audio.push_capture(vec![1]).is_err());
}

#[test]
fn a_failed_output_stream_is_not_used_again() {
    assert!(super::stream_dead(Some("device not available"), false));
    assert!(super::stream_dead(None, true));
    assert!(!super::stream_dead(None, false));
}
