//! Premiere Pro projects through `file.import`: the user's path from the document on disk to a
//! saved FilmCraft project that opens again, with the media the project names linked.

use filmcraft_media::DemoScene;
use filmcraft_project::ItemId;
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use serde_json::json;

use crate::Session;
use crate::media_test_util::{make_movie, tmp_dir};

/// Premiere's orange marker colour, stored as `0xAABBGGRR`.
const MARKER_RGB: [u8; 3] = [0xe9, 0x6f, 0x24];

/// One sequence with a linked video and audio clip of `media` (3 s to 5 s, from 1 s into the
/// media) and an orange marker at 2 s, in Premiere's uncompressed project XML, in the structure
/// Premiere saves: each clip through its sub-clip and master clip to the media's streams.
pub(crate) fn linked_av_project(media: &str) -> String {
    let t = TICKS_PER_SECOND;
    let (start, end) = (3 * t, 5 * t);
    let [r, g, b] = MARKER_RGB.map(u32::from);
    let color = 0xff00_0000 | b << 16 | g << 8 | r;
    let marker = format!(r#"{{"DVAMarker":{{"mCuePointList":[{{"mKey":"k","mValue":"{{\"color\":{color}}}"}}],"mName":"note","mStartTime":{{"ticks":{two}}},"mType":"Comment"}}}}"#, two = 2 * t)
        .replace('"', "&quot;");
    let placed = format!("<TrackItem><Start>{start}</Start><End>{end}</End></TrackItem>");
    let trimmed = format!("<InPoint>{t}</InPoint><OutPoint>{start}</OutPoint><PlaybackSpeed>1</PlaybackSpeed>");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" ?>
<PremiereData Version="3">
<VideoStream ObjectID="1"><FrameRate>10584000000</FrameRate><Duration>{length}</Duration><FrameRect>0,0,64,36</FrameRect></VideoStream>
<AudioStream ObjectID="2"><FrameRate>5292000</FrameRate><Duration>{length}</Duration></AudioStream>
<Media ObjectUID="m"><ActualMediaFilePath>{media}</ActualMediaFilePath><FilePath>{media}</FilePath><VideoStream ObjectRef="1"/><AudioStream ObjectRef="2"/></Media>
<VideoMediaSource ObjectID="3"><MediaSource><Media ObjectURef="m"/></MediaSource><OriginalDuration>{length}</OriginalDuration></VideoMediaSource>
<AudioMediaSource ObjectID="4"><MediaSource><Media ObjectURef="m"/></MediaSource><OriginalDuration>{length}</OriginalDuration></AudioMediaSource>
<VideoClip ObjectID="5"><Clip><Source ObjectRef="3"/></Clip></VideoClip><AudioClip ObjectID="6"><Clip><Source ObjectRef="4"/></Clip></AudioClip>
<MasterClip ObjectUID="mc"><Name>example.mov</Name><Clips><Clip Index="0" ObjectRef="5"/><Clip Index="1" ObjectRef="6"/></Clips></MasterClip>
<VideoClip ObjectID="7"><Clip><Source ObjectRef="3"/>{trimmed}</Clip></VideoClip><AudioClip ObjectID="8"><Clip><Source ObjectRef="4"/>{trimmed}</Clip></AudioClip>
<SubClip ObjectID="9"><Name>example.mov</Name><Clip ObjectRef="7"/><MasterClip ObjectURef="mc"/></SubClip>
<SubClip ObjectID="10"><Name>example.mov</Name><Clip ObjectRef="8"/><MasterClip ObjectURef="mc"/></SubClip>
<VideoClipTrackItem ObjectID="11"><ClipTrackItem>{placed}<SubClip ObjectRef="9"/></ClipTrackItem></VideoClipTrackItem>
<AudioClipTrackItem ObjectID="12"><ClipTrackItem>{placed}<SubClip ObjectRef="10"/></ClipTrackItem></AudioClipTrackItem>
<VideoClipTrack ObjectID="13"><ClipTrack><ClipItems><TrackItems><TrackItem Index="0" ObjectRef="11"/></TrackItems></ClipItems></ClipTrack></VideoClipTrack>
<AudioClipTrack ObjectID="14"><ClipTrack><ClipItems><TrackItems><TrackItem Index="0" ObjectRef="12"/></TrackItems></ClipItems></ClipTrack></AudioClipTrack>
<VideoTrackGroup ObjectID="15"><TrackGroup><Tracks><Track Index="0" ObjectRef="13"/></Tracks><FrameRate>10584000000</FrameRate></TrackGroup><FrameRect>0,0,64,36</FrameRect></VideoTrackGroup>
<AudioTrackGroup ObjectID="16"><TrackGroup><Tracks><Track Index="0" ObjectRef="14"/></Tracks><FrameRate>5292000</FrameRate></TrackGroup></AudioTrackGroup>
<Marker ObjectID="17"><DVAMarker>{marker}</DVAMarker></Marker>
<Markers ObjectID="18"><Markers><Marker Index="0" ObjectRef="17"/></Markers></Markers>
<Link ObjectID="19"><TrackItemGroup><TrackItems><TrackItem Index="0" ObjectRef="11"/><TrackItem Index="1" ObjectRef="12"/></TrackItems></TrackItemGroup></Link>
<Sequence ObjectUID="s"><Name>Example</Name><MarkerOwner><Markers ObjectRef="18"/></MarkerOwner><TrackGroups><TrackGroup Index="0" ObjectRef="15"/><TrackGroup Index="1" ObjectRef="16"/></TrackGroups><PersistentGroupContainer><LinkContainer><Links><Link Index="0" ObjectRef="19"/></Links></LinkContainer></PersistentGroupContainer></Sequence>
</PremiereData>"#,
        length = 8 * t
    )
}

#[test]
fn a_premiere_project_imports_with_its_media_linked_and_the_saved_project_opens_again() {
    let d = tmp_dir("prproj-import");
    let movie = d.join("example.mov");
    make_movie(&movie, DemoScene::OceanSunset, 64, 36, 96);
    let doc = d.join("edit.prproj");
    std::fs::write(&doc, linked_av_project(&movie.to_string_lossy())).unwrap();
    let mut s = Session::default();
    let r = s.execute("file.import", json!({"paths": [doc.to_string_lossy()]})).unwrap();
    assert_eq!(r["errors"].as_array().map(Vec::len), Some(0), "{r}");
    let report = &r["documents"][0];
    assert_eq!((report["linkedMedia"].as_u64(), report["offlineMedia"].as_array().map(Vec::len)), (Some(1), Some(0)), "{report}");
    let seq = ItemId(r["sequences"][0].as_u64().unwrap_or_else(|| panic!("no sequence in {r}")));
    let q = s.project.sequence(seq).unwrap();
    let (v, a) = (&q.video_tracks[0].items[0], &q.audio_tracks[0].items[0]);
    assert!(v.link.is_some() && v.link == a.link, "Premiere's link group stays one");
    assert_eq!(v.item, a.item, "one media item for both");
    assert_eq!((a.start, a.duration, a.source_in), (Tick(3 * TICKS_PER_SECOND), Tick(2 * TICKS_PER_SECOND), Tick(TICKS_PER_SECOND)));
    assert_eq!(q.markers.iter().map(|m| m.rgb()).collect::<Vec<_>>(), [MARKER_RGB], "the marker keeps Premiere's colour");
    // the saved file opens again and holds the same project
    let path = d.join("p.fcproj").to_string_lossy().to_string();
    s.execute("file.saveAs", json!({"path": path})).unwrap();
    let mut t = Session::default();
    t.execute("file.open", json!({"path": path})).unwrap();
    assert_eq!(filmcraft_format::encode(&t.project, false), filmcraft_format::encode(&s.project, false));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn what_a_premiere_import_could_not_read_is_in_its_report() {
    let d = tmp_dir("prproj-report");
    let doc = d.join("edit.prproj");
    let xml = linked_av_project("/nowhere/example.mov").replace("</Tracks><FrameRate>10584000000</FrameRate>", "</Tracks>");
    std::fs::write(&doc, xml).unwrap();
    let mut s = Session::default();
    let r = s.execute("file.import", json!({"paths": [doc.to_string_lossy()]})).unwrap();
    let notes = r["documents"][0]["report"].as_array().unwrap();
    assert!(notes.iter().any(|n| n.as_str().is_some_and(|n| n.contains("frame rate"))), "{r}");
    assert_eq!(r["documents"][0]["offlineMedia"].as_array().map(Vec::len), Some(1), "{r}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_damaged_premiere_project_is_reported_not_skipped() {
    let d = tmp_dir("prproj-damaged");
    let doc = d.join("edit.prproj");
    std::fs::write(&doc, [0x1f, 0x8b, 8, 0, 0, 0]).unwrap();
    let mut s = Session::default();
    let before = s.project.items.len();
    let r = s.execute("file.import", json!({"paths": [doc.to_string_lossy()]}));
    let errors = r.as_ref().map_or(1, |v| v["errors"].as_array().map_or(0, Vec::len));
    assert!(errors > 0, "the user is told: {r:?}");
    assert_eq!(s.project.items.len(), before, "nothing half-imported");
    let _ = std::fs::remove_dir_all(&d);
}
