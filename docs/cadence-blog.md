# why was Rust slower than Python after 8 seconds of silence?

two consecutive commits from [Cadence](https://github.com/happypeepo/Cadence).

```text
3ddb63e  ...compiled silu closes the Rust latency gap
2930bd1  plan: Rust host is slower than Python after GPU idle; milestone 7 on hold
```

the first commit is correct btw.

i was running the same speech model in Python and Rust on my Mac. feed them a folder of audio files and both took about 125ms per clip. pretty happy with that.

then i added an 8 second gap between files.

both got slower. Rust got considerably slower. which would’ve been fine if i was building something that went through folders of audio files.

i was building a dictation app.

## how much do you type in a day?

try saying `&'a mut self` out loud in a room with other people.

but look at how much of your day you spend explaining code.

> the first request after you leave the app alone for a bit is slow. can you check if we’re loading the model again? also run it a few times back to back because i don’t think it happens on the second request.

i’d probably type “check why first request slow”.

i want the longer one. everything after the first sentence saves the coding agent a fair bit of guessing. and i’m happy to say all of it if i can hold a key, talk into whatever text box i’m already in and get on with my work.

there’s a slightly funny privacy argument here. if i’m going to send that prompt to a cloud model anyway, why bother running speech recognition locally?

well, i haven’t decided to send it yet. i might delete half of it. i might be writing in my notes. i’d like the first draft to stay on my machine.

## the Android app came first

[the Flutter app was in the repo](https://github.com/happypeepo/Cadence/commit/9d81ef9) before the desktop UI plan.

the phone handled push to talk, the Mac did the transcription. this gave me a way to measure what i cared about. when i lift my thumb, how long am i staring at an empty text box?

say you speak for 20 seconds. the computer has had 20 whole seconds to do something useful and if you wait till i lift my thumb to start transcribing, you’ve wasted all of them.

there’s a catch though. Cohere’s Transcribe Nano, the model i’d picked, looks at the entire clip to make sense of it. cut the audio up and you change what the model knows about each word.

so i tried cutting whenever i paused. a pause mid-sentence counts too.

## how quiet is quiet enough?

here’s a fun way to make your app feel fast. after two seconds of speech, take the first 300ms of silence you get and start transcribing.

on a [small English test](https://github.com/happypeepo/Cadence/blob/a8dd0cc/docs/plan.md), that took the word error rate from 7.53% to 9.18%. Vietnamese went from 5.21% to 7.99%. you get your text sooner and then you get to spend some quality time with backspace.

i settled on waiting at least six seconds and looking for half a second of quiet. while you’re figuring out the next sentence, Cadence works through the previous chunk.

in a [real-time replay of 20 English clips](https://github.com/happypeepo/Cadence/commit/78f653b), the median wait after release went from 191ms to 132ms. the word error rate went up by 0.23 percentage points. i’ll take that.

then on desktop i had to [keep the mic running *after* you let go](https://github.com/happypeepo/Cadence/commit/f32ac5c).

your finger can finish a sentence slightly before your mouth does. so Cadence checks for 100ms of quiet at the end and gives you up to 400ms to finish that last word.

## anyway, about Rust

the Python and Rust versions both used MLX on Apple Silicon. most of the expensive maths ran on the same GPU. so where was that extra time going?

the experiment that narrowed it down was moving one bit of work to **before** the eight second wait.

before Nano sees your voice, we turn the audio samples into a grid of numbers describing how much energy there is in different frequency bands over time. compute that grid first, let the GPU go idle, then run the model.

the gap went away.

in Rust, parts of that calculation ran on the CPU with trips to the GPU in between. MLX lets you describe a whole sequence of calculations and put off actually running them until you need the result. so i did that and let the first layer of the model kick off the lot.

[on a rerun](https://github.com/happypeepo/Cadence/commit/bd3b65f), the median per-clip slowdown relative to Python fell from 16% to about 1%.

there’s now a [Rust program in the repo](https://github.com/happypeepo/Cadence/blob/main/crates/cadence-nano/examples/idle.rs) whose most important job is to occasionally do nothing.

## i got it down to 139 MB

please don’t use that one.

i wanted to see how small Nano could get before the transcripts became unusable. so i tried storing the model weights with progressively fewer bits. same M4, same [700 recordings across 14 languages](https://github.com/happypeepo/Cadence/blob/main/docs/quant_report.md).

| version | on disk | peak memory | average error |
|---|---:|---:|---:|
| 4 bit | 367 MB | 674 MB | 6.42% |
| 3 bit | 219 MB | 297 MB | 6.57% |
| 2 bit | 191 MB | 270 MB | 7.02% |
| 1 bit | 139 MB | 528 MB | 31.36% |

yes, the 1 bit version used almost twice the memory of the 2 bit one. those tiny weights expand at runtime. cache settings varied too, so don’t credit the entire memory saving to quantization.

i like the 3 bit version on Mac. although if you dictate in Korean you have a pretty good argument against my choice. Korean character error went from 2.86% to 4.81%. take Korean out and the average increase across the other 13 languages is 0.01 percentage points.

50 clips per language. i’d love to run this again with actual dictation.

## what i’d use it for

if you’ve got an Apple Silicon Mac on macOS 26, the first thing i’d try is the built-in Apple speech engine. it’s the default in Cadence. you can skip downloading the model i spent the last few paragraphs talking about.

where Cadence gets interesting for me is explaining something on screen. circle a graph with Draw and say “run this again but leave eight seconds between requests”. you’ve got an annotated crop and a prompt you can edit, both still on your laptop.

try typing that prompt without the graph. you’ll spend longer describing which line you mean than explaining the experiment.

[here’s the preview](https://github.com/happypeepo/Cadence/releases/tag/v0.3.0). Mac has had the most hands-on testing so far. Windows and Linux builds are up too.

and if you do try it, i’m particularly interested in the first sentence you dictate after you’ve gone off to make coffee. i’ve got plenty of data on the second one.
