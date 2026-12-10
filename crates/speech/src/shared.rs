//! The shared recogniser interface (craft-libs' `craft-asr`): any of its transcribers is one of ours,
//! and transcripts convert both ways.

use craft_asr::transcribe as asr;
use filmcraft_project::Transcript;
use filmcraft_project::transcript::{Speaker, Word};

use crate::{Options, ProgressFn, SpeechError, Transcriber};

/// A recogniser's transcript as FilmCraft saves it. craft-asr's [`asr::Transcript`] has the same
/// fields and serialized form as [`Transcript`]; FilmCraft keeps its own type for the project file
/// and its FilmCraft-only lookups, and converts here, where a transcriber hands one over.
pub fn from_asr(t: asr::Transcript) -> Transcript {
    Transcript {
        language: t.language,
        source: t.source,
        speakers: t.speakers.into_iter().map(|sp| Speaker::new(sp.name)).collect(),
        words: t.words.into_iter().map(|w| Word { text: w.text, start: w.start, end: w.end, speaker: w.speaker, confidence: w.confidence }).collect(),
        ..Default::default()
    }
}

/// [`from_asr`] the other way: a saved transcript as a recogniser's, for a [`asr::FixedTranscriber`]
/// (tests, demos and agents that bring their own transcript).
pub fn to_asr(t: Transcript) -> asr::Transcript {
    asr::Transcript {
        language: t.language,
        source: t.source,
        speakers: t.speakers.into_iter().map(|sp| asr::Speaker { name: sp.name }).collect(),
        words: t.words.into_iter().map(|w| asr::Word { text: w.text, start: w.start, end: w.end, speaker: w.speaker, confidence: w.confidence }).collect(),
    }
}

impl From<asr::SpeechError> for SpeechError {
    fn from(e: asr::SpeechError) -> Self {
        match e {
            asr::SpeechError::Cancelled => SpeechError::Cancelled,
            asr::SpeechError::NotInstalled(m) => SpeechError::NotInstalled(m),
            asr::SpeechError::UnknownModel(m) => SpeechError::UnknownModel(m),
            asr::SpeechError::Unavailable(m) => SpeechError::Unavailable(m),
            asr::SpeechError::Model(m) => SpeechError::Model(m),
            asr::SpeechError::Download(m) => SpeechError::Download(m),
            asr::SpeechError::Io(m) => SpeechError::Io(m),
        }
    }
}

impl<T: asr::Transcriber> Transcriber for T {
    fn id(&self) -> String {
        asr::Transcriber::id(self)
    }
    fn transcribe(&self, audio: &[f32], opts: &Options, progress: ProgressFn) -> Result<Transcript, SpeechError> {
        let opts = asr::Options { language: opts.language.clone(), diarize: opts.diarize, max_speakers: opts.max_speakers };
        Ok(from_asr(asr::Transcriber::transcribe(self, audio, &opts, progress)?))
    }
}
