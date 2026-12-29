# I built a dictation app and spent a lot of time measuring silence

## 1. “No, the other one”

Try writing a bug report for this.

There are two buttons on a page. Both say “Save”. One works. The other works too, unless you’ve edited the name, switched tabs, come back and tried to save again. Then it quietly forgets everything you did.

If you were sitting next to me, I’d point at the screen, walk you through it in ten seconds and go, “See?”

Instead, I’m three sentences into describing where a button is.

This is the kind of thing I wanted [Cadence](https://github.com/happypeepo/Cadence) for. I like typing. I’m considerably less fond of typing out an explanation I’ve already said out loud, usually to absolutely nobody, while figuring out what’s wrong.

The basic idea was to hold a key, speak and have the words show up wherever I was typing.

There was one catch. The more useful dictation gets, the more private the stuff you end up saying into it. A draft reply. A client’s name. An impressively candid first attempt at giving feedback.

I wanted my laptop to handle that part.

## 2. The first thing I built was a test

The [first commit](https://github.com/happypeepo/Cadence/commit/915091b) in Cadence has a way to load audio clips, run speech models and generate a report.

I needed to know how much of my computer I’d have to give up to get decent dictation. A model can be brilliant at transcribing speech and still be a pain to keep open alongside a browser, an editor and whatever Docker is doing today.

I checked each model’s output against the reference transcripts in FLEURS, a multilingual speech dataset. Alongside accuracy, I measured speed, file size and memory use.

Early on, I built a way to swap speech engines while Cadence was running. Then I picked Cohere’s Transcribe Nano and took the other two engines out.

Excellent use of everyone’s time.

That work came in handy when I built a Rust version for the Mac. I could run the same recording through both engines and compare Rust’s output with Python’s at each step.

Eventually they agreed on the words. Then I let the computer take a break.

## 3. Eight seconds of doing nothing

Run a bunch of clips back to back and the Rust version looked good. Wait eight seconds between clips and it was about **16% slower than Python**.

Unfortunately, I do occasionally go eight seconds without speaking.

You dictate a sentence, read it back and think for a bit. By then the GPU has had time to go idle.

The slowdown was in the part that turns microphone audio into a representation the model can read. Think of a chart showing how loud each frequency is over time.

The Rust version did some of that maths on the CPU, handed work to the GPU, then came back for more. Those trips were especially expensive after a break.

Using Apple’s MLX library, I could line up the operations and let the GPU run them together with the first layer of the model. With the same eight-second gaps, the [difference dropped to about 1%](https://github.com/happypeepo/Cadence/commit/bd3b65f).

Pauses turned out to be useful, too.

Once you’ve been talking for about six seconds, Cadence starts looking for half a second of quiet. When it finds a good break, it can transcribe what you’ve said so far while you carry on. By the time you let go of the key, there may only be a few words left to process.

## 4. How small can we make it before it gets weird?

About 139 MB, as it turns out.

I tried storing the numbers inside Nano with fewer bits, a technique called quantization. You give up some precision in exchange for a smaller model. The fun part is finding out which bits you’re going to miss.

On an Apple M4, I ran four versions through the [same 700 recordings across 14 languages](https://github.com/happypeepo/Cadence/blob/main/docs/quant_report.md).

Going from four bits to three took the model from 367 MB to 219 MB. The average error rate went from 6.42% to 6.57%. I’d happily take that deal for my own use.

If you dictate in Korean, you might have a different opinion. On the 50 Korean clips, the character error rate went from 2.86% to 4.81%. Japanese actually got better. Fifty clips per language is a small sample, but that’s a lot of detail to hide inside a perfectly respectable average.

At two bits, I saved another 28 MB. At one bit, I got my lovely little 139 MB file.

The average error rate hit 31.36%. It also used more memory at peak than the three-bit version.

Anyway, you can download the three-bit one.

## 5. The cursor has moved

Say you’re dictating a message to a friend about a meeting. Halfway through, you click into the meeting chat to check how someone spelled their name.

You let go of the key.

Where should the sentence go?

I have a strong preference for “absolutely nowhere until we’ve cleared this up”.

On the Mac, Cadence checks the original text field and selection again before it types. If something’s changed, you can copy the transcript yourself. That extra click is a bargain given the sentence you were about to contribute to the meeting.

Even finding the text field turned into a project. In apps like Claude and Codex, I could see the cursor blinking away while macOS reported no focused text field. It turns out some apps only expose that information once an accessibility tool asks. One of the [fixes after the preview release](https://github.com/happypeepo/Cadence/commit/0b27ae3) was to ask as each app came to the front.

There’s a similar question about what happens to your words afterwards. Cadence runs speech recognition locally, and a fresh install starts with transcript history, audio saving and wake-word listening turned off. Your latest unsaved text stays available on the Home screen so you can rescue it if insertion fails.

## 6. Back to that stupid button

Here’s where I think Cadence is at its best.

Open the bug report. With Cadence Draw enabled on the Mac, hit Control–Option–D, circle the second Save button and say this.

> Change the name, switch to Billing, then come back and click this. It says it saved, but refresh the page and the old name’s back.

Now you’ve got the explanation and a little annotated screenshot you can drag into the report. The word “this” is doing an enormous amount of work, and for once the person reading it knows exactly what you mean.

I get to explain something the way I would if you were sitting next to me. You get to read it whenever you like. Neither of us has to get on a call.

[Cadence is available as a public preview](https://github.com/happypeepo/Cadence/releases/tag/v0.3.0) for macOS, Windows and Linux. Apple Silicon is where it’s had the most hands-on testing. Some features, including Draw, still need more testing on Windows and Linux hardware.

If you give it a go, try explaining the last weird bug you ran into. I’d love to know where you reached for the keyboard.

Especially if it was to type “no, the other one”.
