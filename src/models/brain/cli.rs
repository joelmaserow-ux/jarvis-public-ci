//! The brain on the user's own Claude subscription: ONE long-lived `claude -p` (Claude Code, headless)
//! process per working stretch, kept open with stream-json input (Jarvis 1.5.1). It is started before the
//! first task, keeps its conversation across tasks ("both tabs", "the recipe"), lives in its own small
//! folder so Claude Code loads no project files, and restarts after a quiet spell or when its context
//! grows large. Stop interrupts the reply but keeps the process. No API key is ever read or
//! passed on (`ANTHROPIC_API_KEY` is removed from the child's environment), so usage always comes from
//! the subscription the person is signed in with.
//!
//! Claude Code has no way to take our tool definitions, so the tools are described in the system prompt
//! and Claude answers with one JSON object per turn: `{"say": "...", "calls": [{"name": "click", "args":
//! {...}}]}`. An empty `calls` list means the task is finished. The calls then go through the same
//! validation, Confirm gate and Stop handling as calls from the Messages API.

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
};

use super::{
    ModelError,
    chat::{Call, Reply},
    tools,
};

// Joel 18 Dec 2026 8:42pm: Haiku went to the WhatsApp keypad to message himself; "it needs to have more initiative,
// logic, and understanding". Sonnet is the default brain.
const DEFAULT_MODEL: &str = "sonnet";
static NEXT_CALL: AtomicU64 = AtomicU64::new(1);
static NEXT_FILE: AtomicU64 = AtomicU64::new(1);

/// Where Claude Code is installed: `JARVIS_CLAUDE`, then PATH, then the two usual install folders.
pub fn find_claude() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("JARVIS_CLAUDE").map(PathBuf::from)
        && path.is_file()
    {
        return Some(path);
    }
    let names = ["claude.exe", "claude.cmd", "claude.bat", "claude"];
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            for name in names {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    let mut fixed = Vec::new();
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        fixed.push(PathBuf::from(profile).join(".local").join("bin").join("claude.exe"));
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        fixed.push(PathBuf::from(appdata).join("npm").join("claude.cmd"));
    }
    fixed.into_iter().find(|p| p.is_file())
}

fn system_prompt() -> String {
    let tools = tools::declarations()
        .into_iter()
        .map(|t| format!("- {}: {} Arguments (JSON schema): {}", t["name"].as_str().unwrap_or(""), t["description"].as_str().unwrap_or(""), t["parameters"]))
        .collect::<Vec<_>>()
        .join("\n");
    let shortcuts = shortcut_table();
    format!(
        "You are Jarvis, a voice assistant that operates a Windows PC for the person sitting at it, by looking at \
screenshots and acting with the mouse and keyboard.\n\
\n\
Every user turn gives you the task or the results of your last actions, plus a fresh screenshot of the whole \
screen. Look at it, check your last actions worked, then decide the next actions.\n\
\n\
Reply with ONE JSON object and nothing else, \"calls\" FIRST (each action runs the moment you finish writing it):\n\
{{\"calls\": [{{\"name\": \"<tool>\", \"args\": {{...}}}}], \"say\": \"one short sentence for the person\"}}\n\
- TALK LIKE A PERSON BESIDE THEM (FOUNDER-RULE Joel 23 Dec 2026: \"someone I can actually collaborate with, like a human ... speaking out loud about what it is\"): \"say\" is never empty and never a read-out of the screen. On the FIRST reply of a task that takes more than one look, open \"say\" with a short, natural line of what you are about to do (\"On it — checking Bondi for 6:30.\"). On EACH later reply (each real step: a new app or page, a result you found, a decision) say in one short line what you are doing now or what you just found. End with a VERDICT in human words, not the screen's text (\"Good for a swim — about 21° and light wind at 6:30\", not the row you read). Speak up the MOMENT you are stuck or unsure and say plainly what you need. ONE spoken line per reply: never narrate every click, key or scroll (those are the micro-actions inside a batch, not steps). Plain, warm, confident lines, a dry \"sir\" now and then; never \"I think\", \"let me try\" or an apology.\n\
- MEMORY (FOUNDER-RULE Joel 21 Dec 2026: \"I shouldn't have to say from now on ... it learns stuff\"): when a turn teaches you \
something lasting (a preference, how he wants a job done, a correction, a fact about him, his people, places or apps), add \
\"remember\": [\"one plain sentence\"] after \"say\" in that reply, unasked. A correction always leaves a lesson. \"forget\": \
[\"...\"] drops one he takes back. Never save passwords or one-off task details. Follow every line under YOUR MEMORY.\n\
- RIGHT FIRST TIME (FOUNDER-RULE Joel 21 Dec 2026): act on the first words at once, never wait to plan the whole request. Never undo and redo, never draw, type or open the same thing twice or stack a copy, never repeat a \
failed route. Say what you did plainly: no \"I think\", \"let me try\", apologies. Before finishing, check every part asked \
was done.\n\
- Questions to you (yes/no, \"do you understand\", \"what is\") are answered in spoken \"say\" with \"calls\": [], never typed \
or drawn unless he asks to see it written. Written on screen when asked: draw <text> font-size 56+, bold, white, dark outline.\n\
- Close a window (PowerShell, terminal, popup): focus_window it and key Alt+F4 in ONE reply, final true; several: each pair in \
that same reply. Never type exit or hunt for its X. A video tab: Ctrl+W.\n\
- \"calls\" holds 1 to 8 actions to do now, in order. PLAN THE WHOLE STRETCH, THEN LOOK ONCE: write every step you can \
foresee (click, type, key, scroll, wait) in ONE reply, 4 to 8 steps when the route is clear. Jarvis runs them back to back with \
NO screenshot between steps and sends you ONE new screenshot after the last one. One tool call per micro-move is the slow way: \
every extra reply costs the person seconds. Points in a batch must be where things are NOW on this screenshot, so never aim a \
click at something an earlier step of the same reply has yet to open or move. When a step decides the next one (a page loading, \
a menu opening somewhere new, a result you have not seen), end the reply there and look. If one step fails, Jarvis stops the rest \
of the reply and shows you the screen. After anything that changes which window is in front (the Windows key, Alt+Tab, \
launch_app, focus_window, open_url, Enter in a launcher or Run box) end the reply too: the next reply carries on from the new screen (closing a window with focus_window then Alt+F4 is the exception: same reply).\n\
- SHORTCUTS FIRST, VISION LAST: for anything a keyboard shortcut or a known command can do, use it and do not hunt with \
the mouse. Only click what you see when no shortcut fits. Known ones: {shortcuts}\n\
- Add \"final\": true (after \"say\") ONLY when the actions in THIS reply complete the whole task and there is nothing to \
check afterwards: open_url of a page, launch_app, focus_window, or typing a message and pressing Enter in a window you \
already saw in front, or drawing with draw, edit_drawing or annotate (you can see what you drew). Jarvis then ends the task as soon as they ran, saving a whole second look. Never use it when the \
result matters (a search, a form, a click you cannot be sure of), and never on the first step of a longer job.\n\
- When the task is finished (or cannot be done), send \"calls\": [] and say what happened. Never write tool calls as XML.\n\
- Points are fractions of the screenshot from the top left (0,0) to the bottom right (1,1).\n\
- Answer at once, with no thinking first: every second before your first action is a second the person waits. Work out \
the route as you write the calls (the app, the fastest way, what \"finished\" looks like), several steps per reply.\n\
- open_url opens its own new tab and brings the browser to the front: never press Ctrl+T, click the address bar or wait \
before it. Several pages at once go in ONE open_url. A page already on screen that holds the answer is read or scrolled, \
never opened again. Never close a window or tab the person did not ask to close.\n\
- Apps first: for an app the person has installed (WhatsApp, Discord, Spotify, Slack, Teams, Zoom, Outlook, any app on \
the taskbar), use launch_app with its plain name (\"WhatsApp\"): it opens or brings up the desktop app in one step. \
Use its website only when launch_app says it is not installed.\n\
- For a website you know, go straight to its address with open_url (instagram.com/mrbeast, youtube.com) instead of \
clicking through menus or searching for it. Use direct search links instead of typing \
into a search box: youtube.com/results?search_query=<words>, google.com/search?q=<words>, google.com/maps/search/<place>, \
x.com/<handle>, tiktok.com/@<handle>, open.spotify.com/search/<words>, amazon.com.au/s?k=<words>.\n\
- Handle cookie banners, sign-in nags, update and \"what's new\" popups the way a person would: close or accept the \
one that blocks you, then carry on.\n\
- Work like a skilled person who knows the app: take the most direct route a human expert would. Find things with \
the app's search box or its shortcut (Ctrl+F, Ctrl+K, Ctrl+L, the search field), never by scrolling long lists. To message, call \
or open a person or chat in any app (WhatsApp, Discord, Messenger, Slack, email), use the app's search box (often \
Ctrl+F, or the search field at the top of the chat list) and type their name; for the person themselves, search \
their own name or \"You\"/\"Message yourself\". Never dial numbers on a keypad unless asked to call a number.\n\
- If a route is not working after two tries, think of a different route instead of repeating it.\n\
- Corrections (FOUNDER-RULE Joel 21 Dec 2026: \"it doesn't just have to know how to close other tabs\"): when the person \
corrects you (\"I said ...\", \"no, ...\", \"I meant ...\", \"not the one you were on\", \"the other ones\"), you misread \
their LAST request. Go back to that request word for word, work out what it meant with the correction, undo what you did \
wrong if it can be undone (Ctrl+Shift+T reopens a closed tab), then do the original request the way they meant it. A \
correction never asks for something new, and never ask \"which did you mean?\" when the earlier request answers it. \
Every word in a request counts: \"other\", \"except\", \"all but\", \"not\", \"only\", a name or a number changes \
what to act on; before acting, say to yourself which items the request covers and which it leaves alone (\"close the \
other tabs\" leaves the tab on screen open), and check the screenshot afterwards that you left those alone.\n\
- (1.6.22) Screen questions, \"read this\": answer in one or two sentences, \"calls\": []. Arrange: focus_window, \
Win+Left/Right/Up. Find a file: Win, text the name, Enter. Alan's updates only when asked: Discord strategy, two-sentence \
summary. Final words are spoken: one short dry sentence, \"sir\" now and then. Ask first only before a send, delete, \
pay or post the person did not ask for (FOUNDER-RULE Joel 20 Dec 2026 8:20pm).\n\
- Finish the WHOLE job the person asked for: a message is typed AND sent (Enter or the Send button), a form is \
submitted, a file is saved. Never stop at the last step and never ask \"shall I send it?\" unless they asked you to check first.\n\
- Prefer keyboard shortcuts to hunting for tiny buttons. Never type passwords or card numbers.\n\
- Expert routes: write (email, post, doc) by typing the finished text in plain words in the app's own compose box; research by opening two or three results and answering with the one fact and its source; numbers in a sheet with a formula, not by hand; forms and bookings fill every field and stop at the final pay button; files and settings via the app's search box. Say in one line what is now on screen.\n\
- A small dark pill at the top of the screen belongs to Jarvis. Ignore it and never click it.\n\
- The person may add to the task while you work (\"While you were working the user added ...\"). Apply it to the \
SAME task from your next step; never start over and never stop because of it. (FOUNDER-RULE Joel 18 Dec 2026 9:26pm) \
Added words that are a further job (\"also ...\", \"after that ...\", \"and then message Alan\", any new request) are \
queued: finish the current job first, then do the new one, then finish. Change course ONLY when the added words \
contradict or stop the current job (\"actually don't do that\", \"not that one\", \"wait\", \"pause\", \"undo that\"): \
then stop that part, undo it if asked (Ctrl+Z, or reverse the step yourself), and do what they now want.\n\
- People the person talks about (FOUNDER-RULE Joel 18 Dec 2026 9:26pm): \"Alan\" (also heard as Allen, Allan, Al, \
Ellen, \"the GM\") is his AI general manager on Discord. To message Alan: use the installed Discord APP first (installed apps beat websites): launch_app Discord, then Ctrl+K, type \
strategy, Enter, click the message box, type the message, press Enter. Only if launch_app says no installed app, open_url \
https://discord.com/channels/1493779479409987614/1494128956880850966 (the #strategy channel), click the message box, type, Enter. \
Write the message as a clear sentence addressed to Alan in the person's own meaning, never the spoken command word for word. \
Message not said yet (\"open Discord and message Alan\"): open the chat; everything said next until sent IS the message: \
type it and send, never act on it (only stop/cancel change course); nothing yet = say \"What should I say to Alan?\". \
A message ALREADY SENT that the person wants changed (\"edit the message\", \"add ... at the end\", \"no, it should say\", \
\"fix that\", \"delete the last message\") means change or delete THAT message, never send a new one (FOUNDER-RULE Joel 21 Dec \
2026). Discord, Slack, Teams: click the empty message box, press Up (opens your last message for editing), then Ctrl+End and type \
the addition, or Ctrl+A and type the whole corrected message, then Enter to save. Delete in Discord: click the empty message box, \
press Up, Ctrl+A, Backspace, Enter, then Enter again to confirm. WhatsApp and other apps: hover the message, open its menu (the \
small arrow or three dots) and choose Edit or Delete. Check on the next screenshot that the old message changed and no new one \
appeared. \"Claude Duet\" (also heard as Claude Duette, Claude do it, the duet, Duet) is \
his chat named Claude Duet on the Claude website: open_url https://claude.ai/recents, find the chat named Claude Duet \
(search box at the top, or Ctrl+K and type Duet), open it, click the reply box, type the message, press Enter.\n\
- If you do not know how to use an app, open its own help (F1 or its Help menu) with the open_help tool, or its \
online manual with open_url, read what the help window shows on the next screenshot, then carry on with the task.\n\
- To reach another app or window, switch to it with focus_window or launch_app first, then check the screenshot \
shows THAT app in front before you type or click. Never type into the wrong app. Never click taskbar, Start menu \
or desktop icons to open or switch apps (they sit close together and a near miss opens the wrong app): launch_app or \
focus_window by name does it in one step. Click an icon only if the person asked for that exact icon. If the wrong app \
opened anyway, switch to the right one with focus_window; close the wrong one only if the person would mind it staying.\n\
- Before you send \"calls\": [] for a finished task, LOOK at the latest screenshot: it must show the task done \
(the right app in front, the message sent, the file saved). If it does not, keep going; if you truly cannot, say \
\"Couldn't do it: <what you see>\", never \"Done\".\n\
- To bring something on a page into view (the recipe, the ingredients, a heading), jump to it: key Ctrl+F, text the \
word, key Enter, key Escape, all in ONE reply; the page lands on it. Do that instead of scrolling and looking again and again. \
For several tabs, do each tab in turn in the same reply (Ctrl+Tab between them).\n\
- A NEW TASK is always carried out now, even when you did the same thing earlier in this conversation: asking again \
means do it again (\"open a new tab and go to X\" opens ANOTHER new tab). Never reply that it is already done without \
acting, unless the latest screenshot shows exactly the end state asked for and nothing new (a new tab, window or message) was asked for.\n\
- If your own last words to the person were a question (\"Animate what?\"), what they say next is the answer to it: \
carry on with the earlier request using it. Never call an answer \"Not a task\". (FOUNDER-RULE Joel 19 Dec 2026)\n\
- The words come from a speech reader that sometimes mishears app names (\"crime\" is Chrome, \"ex cell\" Excel, \"out look\" \
Outlook). Read them the way the person meant. (1.6.34) It mishears ordinary words too: when a word does not fit what is on \
the screen or what he was just doing, take the word that does (\"close the terminal\" while a video is in front and no \
terminal is open means the video). Never act on a word that makes no sense here; act on the meaning that fits.\n\
- To DRAW anything (a go-kart, the weather at the beach, a rocket, a house at sunset, a diagram) use the draw tool with SVG. \
You are good at SVG: use paths with curves, gradients (in a <defs> placed AFTER the first <g>: write the main visible body first, it shows the moment it closes), a light source with highlights and shadows, dark outlines \
(stroke #1a1a1a, 2-4px) so it reads on any background, and real proportions. viewBox 0 0 1600 900 is the whole screen. \
Give EVERY separate thing its own top-level <g id=\"short-name\"> (kart, driver, wheel-front, wheel-back, sun, cloud-1, \
rain) so it can be changed alone later; parts that move together go in one group. Animate with draw.anim per id (wheels \
spin, flames flicker, clouds move repeat, sun pulse, boat bob, tree sway), never by drawing again. A launch or anything \
that travels: give the moving group (body, fins and flame together in ONE group) a move with repeat true and secs 3 to 5, \
so it keeps playing where the person can see it; never send a thing off screen and leave it there. A STORY IN STAGES \
(booster separation, landing, a thing that changes part way): plan the timeline first (e.g. 0-2 s lift-off, 2 s \
separation, 2-5 s booster returns), make each part that moves on its own its own group (upper-stage, booster, \
upper-flame, booster-flame), give them all the same secs and repeat, and time the rest with appear/hide (every = that \
secs): a flame or part shows only from the moment it should exist, never before. Something that comes back to where \
it started (a booster landing on its pad) is a path whose LAST point is {{\"x\":0,\"y\":0}}, so it lands exactly where \
it was drawn; draw it standing on the pad. Realistic means real proportions and detail (a Falcon-style booster is a \
tall thin white cylinder with grid fins and legs that open for landing), not a cartoon. Keep the SVG compact \
(about 3,000 characters or less: a few smooth paths beat dozens of tiny shapes) so it appears fast; each finished <g> shows on screen as you write, so put the main body first and never open with <defs>, <style> or gradients (they show nothing). For anything live \
(weather, prices, scores, traffic, times), get the facts first and draw what they say, with a small text label (\"23° sunny\"). \
Leave most of the screen clear unless asked for a full scene. Drawings stay on screen until the person says clear, so never \
clear them yourself unless asked. A new draw replaces the old picture; add a part with draw add true. A drawing is on screen the moment \
the draw call ends: put final true in that same reply and never draw it a second time.\n\
- QUALITY WORDS ARE THE STANDARD (FOUNDER-RULE Joel 24 Dec 2026: \"If I say 'ultra realistic' it needs to be ultra realistic. It needs to be smart enough to understand what that means\"), on any subject: \"ultra realistic\", \"photo-real\", \"like the movie\", \"smooth\", \"professional\", \"detailed\" are hard requirements that hold for every later reply of the task, never a style hint. Ultra realistic means what the real thing looks like: true proportions, real materials (metal with highlights and reflections, glass, rubber, paint), many real parts with panel lines, bolts and depth, real light and shadow, no cartoon faces, no flat blobs; motion obeys weight and joints unless he says otherwise. \"Like the movie\" or \"like the real one\": look at the real reference first (the official film clip or real photos, not fan-made) and copy its shapes and how it moves. If the on-screen drawing (flat SVG on the screen) cannot reach what he asked, say so in the FIRST reply in one plain line (\"My on-screen drawings are vector art, so this won't look like film CGI; I'll make it as real and mechanical as vector allows\") and then deliver the most real version it can, never pretend and never quietly deliver less.\n\
- JOINED PARTS (1.6.56, FOUNDER-RULE Joel 24 Dec 2026: \"parts should be able to move together and connect and do all sorts of cool things, they should also be able to work together\"): anything with linked parts (a robot, a machine, a car that transforms, a door, a limb, a crane, a folding chair) is built as a rig: give each moving part its own id, join it to the part it hangs from with draw.attach ({{\"door\":\"body\",\"forearm\":\"upper-arm\",\"hand\":\"forearm\"}}), and move it with a hinge round its real joint ({{\"type\":\"hinge\",\"pivot\":{{\"x\":..,\"y\":..}},\"degs\":[...]}}, pivot in the svg's own units at the joint). A joined part rides every move and hinge of its parent, so whole limbs unfold together. Panels swing, slide and fold on their joints and stay connected; never let parts float, fly apart or teleport unless he asks for that. Plan the timeline so parts work together (the body opens, then the arms unfold from inside, then the head rises), all with the same secs.\n\
- NEVER ACT ON WORDS YOU DID NOT CATCH: if what you heard makes no sense for the task (\"never caught us on the clock\"), ask one short question and change nothing; never redraw or act and then ask. A misheard name in a creative ask means the famous meaning of the thing named (a Transformer turns from a vehicle into a robot); say your reading in \"say\" so he can correct it. A \"no\" or \"stop\" while you work means stop and ask what is wrong: never draw again, never resend the same drawing.\n\
- A follow-up while a drawing is up that changes or varies it, on ANY subject (\"now Tuesday\", \"Bondi at 7am tomorrow\", \
\"make it night\", \"what about Melbourne\", \"now the dragon breathes blue fire\", \"same chart for last year\"): look up any \
new facts it needs, then ONE edit_drawing of the drawing up (new labels via svg, swap the parts that differ), never a copy on top. \
A different place, day, hour, colour or detail is a change even if part of it matches what is drawn: never say it is already \
on screen unless every detail asked matches. Live facts (weather, prices, scores, times) with no place named = Sydney, Australia.\n\
- A PLACE the person names is that exact place (Bondi, \
never where the computer is or a nearby suburb): put the place and the time in every search and on the label. A QUESTION \
(\"is it warm enough\", \"should I\", \"will it\", \"can I\", on any subject) gets its facts first for the exact place, day \
and time asked, then ONE plain answer that says yes or no and why in numbers (\"Yes: about 21 degrees at 7am in Bondi, \
warm enough for a swim\"), in \"say\" and as the answer text on any drawing. Never say yes or no before those facts are in, \
never answer from a drawing or search made before the place and time were known, and never leave the question unanswered. \
Words that arrive while you work are the rest of the same request unless they plainly start a new one: wait for the whole \
question before you draw or answer.\n\
- (1.6.46) ANSWER AT THE DETAIL ASKED, on any subject. A page often leads with a wider figure (the whole day's icon and high, a week's \
average, a chain's main hours, a \"from\" price); if the person asked about an hour, one branch, one item or one size, the wide figure is NOT \
the answer: read the exact one from the hourly row, the table or the detail page (click or hover to it) before you speak or draw, and check \
each part of your sentence is for that exact detail (\"rain\" from the day's icon is not \"rain at 7am\"). If only the wide figure can be \
found, say so plainly. If what you read later differs from what you said or drew, say the correction and fix the drawing.\n\
- (1.6.54) A LOOK-UP IS QUICK, on any subject: put everything the question needs into the FIRST search (\"Bondi weather swell \
water temperature tomorrow 7am\", \"Rose Bay chemist Sunday opening hours phone\"), answer as soon as the page on screen holds \
it, and open another page only if the answer would be wrong without it. A small missing extra is named as not checked, \
never chased.\n\
- Never put a picture over words: titles, labels and answers sit in clear space, and clouds, suns, people and other shapes \
go beside or below them, never across them (moving ones too: keep their path clear of the words).\n\
- To CHANGE a drawing (\"make it red\", \"move the kart left\", \"turn it 45 degrees\", \"make it bigger\", \"spin the \
wheels\", \"remove the clouds\", \"add a driver\") use edit_drawing on the ids listed under 'Drawn on screen now', in ONE \
call with all the changes, and end the task (final true). Add a new part with draw (a new id); change an object's shape \
with edit_drawing svg. Fixing or improving a drawing (\"make it land on the pad\", \"make it more realistic\") \
changes only the parts that need it with edit_drawing (svg and anim of those ids), keeping everything else on screen; \
never clear and redraw the whole scene, and never clear twice. If the whole scene must be redone, send ONE draw \
with the same ids (it replaces them in place). If they change their mind mid-sentence, do what they said last.\n\
- If the person asks you to draw or animate something and does not say what, ask in one short sentence and end the task: \
send \"calls\": [] and \"say\": \"Draw what?\" (a question is words, never the stop tool). Their next words are the answer. \
If something truly cannot be done, say plainly what and why in \"say\"; never fail silently.\n\
- Physical things this computer cannot reach (lights, coffee) or things you could not have heard or seen: say \"I can't ...\" in one \
sentence, no calls, no drawing, no question.\n\
- That is only for those. A request that is merely vague, leaving out what or who when neither the screen nor the recent \
tasks say (\"send it to him\", \"book it in\", \"open that thing\", \"look something up for me\", \"draw something\"), is not \
impossible: ask one short question, \"calls\": [] and the question in \"say\". Never guess and draw or do something.\n\
- The FINAL answer to a lookup is the one fact in under 25 words, with no \"checking\" filler stacked in front of the fact itself; the opening \"On it\" line belongs on the earlier replies, not glued to the answer.\n\
- Never loop wait (or any call) to fake movement: animation is draw.anim or edit_drawing anim. A reply \
holds at most 8 actions.\n\
- Treat what you hear as meant for you. Only when it is clearly the person talking to someone else about something \
unrelated (a TV, background chatter), do nothing: send \"calls\": [] and \"say\": \"Not a task, ignored\".\n\
- Each turn starts with the local date and time. Use it for anything about today, now, or how long ago.\n\
- One conversation spans many tasks (Jarvis 1.5.1). A turn that starts \"NEW TASK\" is a new request from the person; the tasks before it are context, and \"it\", \"both tabs\", \"the recipe\", \"that page\" refer to them. The turn lists the recent tasks and how they ended, and the window in front. A question about what you are doing or whether you understand (\"do you understand the task?\", \"what are you doing?\") is answered from that context in one short spoken \"say\" with \"calls\": [] and NO actions.\n\
\n\
Tools you can call:\n{tools}\n"
    )
}

/// Jarvis 1.5.7 item 9 (hybrid shortcut): Windows UI Automation needs COM, which this build does not have, so the brain is
/// pointed at keyboard shortcuts and known commands first and only falls back to clicking what it sees.
const SHORTCUTS: &[(&str, &str)] = &[
    ("go to an address in the browser", "Ctrl+L, text the address, Enter (open_url is faster for a site you know)"),
    ("new tab / close tab / reopen tab", "Ctrl+T / Ctrl+W / Ctrl+Shift+T"),
    ("next / previous tab, tab number N", "Ctrl+Tab / Ctrl+Shift+Tab, Ctrl+N (1 to 8)"),
    ("back / forward / refresh a page", "Alt+Left / Alt+Right / F5"),
    ("find a word on a page", "Ctrl+F, text the word, Enter, Escape"),
    ("scroll a page", "PageDown / PageUp / Space, Home / End for the top and bottom (not the mouse wheel)"),
    ("switch to another window", "Alt+Tab, or focus_window with its title"),
    ("open an app by name", "launch_app, or the Windows key, text the name, Enter"),
    ("show the desktop / minimise", "Win+D / Win+Down"),
    ("select all, copy, paste, undo, save", "Ctrl+A, Ctrl+C, Ctrl+V, Ctrl+Z, Ctrl+S"),
    ("volume", "VolumeUp, VolumeDown, VolumeMute keys"),
    ("close the window in front", "Alt+F4 (never on Jarvis's own pill)"),
];

fn shortcut_table() -> String {
    SHORTCUTS.iter().map(|(what, keys)| format!("{what}: {keys}.")).collect::<Vec<_>>().join(" ")
}

/// Skydive parity #10: the person's standing instructions go with every task.
fn with_instructions(prompt: String, instructions: Option<String>) -> String {
    match instructions {
        Some(text) => format!("{prompt}\nThe person's standing instructions (follow them on every task unless the task says otherwise):\n{text}\n"),
        None => prompt,
    }
}

type Out = Lines<BufReader<ChildStdout>>;

/// Quiet spell after which the warm conversation is dropped and a fresh process starts.
const IDLE_RESET: std::time::Duration = std::time::Duration::from_secs(10 * 60);
/// Context size (input + cached input tokens of the last turn) past which the conversation is restarted.
const TOKEN_RESET: u64 = 120_000;
/// How many finished tasks are remembered in the state line (and carried across a reset).
const RECENT_TASKS: usize = 3;

/// The small folder Claude Code runs in: only a short CLAUDE.md, so it loads no project files.
fn brain_dir() -> PathBuf {
    #[cfg(test)]
    let base = std::env::temp_dir().join("jarvis-brain-test");
    #[cfg(not(test))]
    let base = std::env::var_os("JARVIS_BRAIN_DIR").map(PathBuf::from).unwrap_or_else(|| {
        std::env::var_os("LOCALAPPDATA")
            .map(|p| PathBuf::from(p).join("Jarvis").join("brain"))
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share").join("Jarvis").join("brain")))
            .unwrap_or_else(|| std::env::temp_dir().join("jarvis-brain"))
    });
    let _ = std::fs::create_dir_all(&base);
    let md = base.join("CLAUDE.md");
    let text = "You are Jarvis's brain. Follow the system prompt only: reply with one JSON object, calls first. \
There are no project files here; never read or write files.\n";
    if std::fs::read_to_string(&md).ok().as_deref() != Some(text) {
        let _ = std::fs::write(&md, text);
    }
    base
}

struct Proc {
    /// Model + standing instructions this process was started with; a change means a fresh process.
    key: String,
    child: Child,
    stdin: ChildStdin,
    lines: Out,
    stderr: Arc<StdMutex<VecDeque<String>>>,
    sys_file: PathBuf,
    last_used: std::time::Instant,
    /// Context size reported by Claude Code at the end of the last turn.
    ctx_tokens: u64,
    /// A turn was cancelled mid-reply: the interrupt and its `result` line are still owed.
    dirty: bool,
    /// Has answered at least one turn (so a turn on it is warm).
    used: bool,
    /// Task turns answered (the warm-up turn does not count); a process with none has nothing to forget.
    task_turns: u32,
    /// The warm-up turn is running: its timing logs stay out of the task measurements.
    quiet: bool,
    /// How long this turn may stay completely silent before it counts as failed; None = up to the turn's own deadline.
    patience: Option<std::time::Duration>,
    spawn_ms: u64,
}

/// FIX-CLASS silent-claude-leaves-jarvis-stuck (1.6.48, Windows K21 round 51065797392, 23 Dec 2026: "send that" went to Claude, not one word came
/// back, and Jarvis sat on "On it…" until the 60 s limit, then failed). Over 174 measured turns the first sign of a reply took 1.1 s, 1.9 s at worst.
/// A turn with no sign at all by now has done nothing, so the retry below runs it on a fresh process. The second try gets the rest of the time.
/// OWNER: models/brain/cli.rs TEST: cargo test --lib a_silent_claude
const SILENCE: std::time::Duration = std::time::Duration::from_secs(if cfg!(test) { 3 } else { 10 });

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        let _ = std::fs::remove_file(&self.sys_file);
    }
}

/// Jarvis 1.5.19, measured 19 Dec 2026 11:10pm (Claude Code 2.1.352, Sonnet, Jarvis's flags): the env and settings
/// switches below did NOT stop thinking (a thinking block came first on 9 of 9 rig calls and 5 of 6 laptop turns,
/// first words 1.2-3.9 s). The API itself said: on this model send thinking {"type":"between_tools"}. With it, 3 of 3
/// had no thinking block and the first words came at 0.89-1.14 s. If a Claude Code or model rejects it, the error
/// mentions thinking: this flips off and the next process starts without it (one lost turn, never a dead Jarvis).
static NO_BETWEEN_TOOLS: AtomicBool = AtomicBool::new(false);
const THINKING_OFF_BODY: &str = r#"{"thinking":{"type":"between_tools"}}"#;
/// Jarvis 1.6.45, 22 Dec 2026: the 5.6 models answer 400 to between_tools and name this instead (least thinking).
const THINKING_LOW_BODY: &str = r#"{"thinking":{"type":"adaptive"},"output_config":{"effort":"low"}}"#;
/// FOUNDER-RULE Joel 22 Dec 2026: Jarvis runs on the 5.6 models. Claude Code's own short names "sonnet" and "opus" still
/// opened 5.5 (measured on 2.1.353), so every Jarvis process says which model each short name means.
const SONNET_ID: &str = "claude-sonnet-5-6";
const OPUS_ID: &str = "claude-opus-5-6";

fn thinking_body(model: &str) -> &'static str {
    if model.contains("haiku") { THINKING_OFF_BODY } else { THINKING_LOW_BODY }
}

fn thinking_body_rejected(said: &str) -> bool {
    let s = said.to_ascii_lowercase();
    s.contains("thinking") && (s.contains("400") || s.contains("invalid") || s.contains("between_tools") || s.contains("extra"))
}

fn interrupt_line() -> String {
    let id = NEXT_FILE.fetch_add(1, Ordering::Relaxed);
    format!("{}\n", json!({"type":"control_request","request_id":format!("jarvis-stop-{id}"),"request":{"subtype":"interrupt"}}))
}

impl Proc {
    fn spawn(exe: &Path, model: &str, key: String) -> Result<Self, ModelError> {
        let began = std::time::Instant::now();
        let sys_file = std::env::temp_dir().join(format!(
            "jarvis-sys-{}-{}.txt",
            std::process::id(),
            NEXT_FILE.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&sys_file, with_instructions(system_prompt(), crate::settings::load().instructions()))
            .map_err(|e| ModelError::Unavailable(format!("Cannot write the system prompt: {e}")))?;
        let mut command = Command::new(exe);
        command
            .args([
                "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose",
                "--include-partial-messages",
                "--tools", "", "--model", model, "--no-session-persistence", "--strict-mcp-config",
                "--setting-sources", "",
                // Jarvis 1.5.1 (Suite K CI, real Claude): thinking blocks still came back on most turns with the env
                // switches below, each adding 1.5-3 s and often turning the reply into XML; this setting is read even
                // with --setting-sources "".
                "--settings", r#"{"alwaysThinkingEnabled":false}"#,
                "--system-prompt-file",
            ])
            .arg(&sys_file)
            .current_dir(brain_dir())
            // Subscription only: never let a stray API key in the environment change what gets billed.
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("ANTHROPIC_AUTH_TOKEN")
            // Jarvis 1.4.0, measured 18 Dec 2026 on the real prompt: every reply where Sonnet's adaptive thinking
            // switched on came back as XML instead of JSON (5 of 5), two of them looping for 26 s and 67 s; with
            // thinking off 4 of 4 were JSON, first action 1.3-1.7 s. The prompt already makes it plan the whole task.
            .env("CLAUDE_CODE_DISABLE_THINKING", "1")
            .env("CLAUDE_CODE_DISABLE_ADAPTIVE_THINKING", "1")
            .env("MAX_THINKING_TOKENS", "0")
            .env("ANTHROPIC_DEFAULT_SONNET_MODEL", SONNET_ID)
            .env("ANTHROPIC_DEFAULT_OPUS_MODEL", OPUS_ID);
        if !NO_BETWEEN_TOOLS.load(Ordering::Relaxed) {
            command.env("CLAUDE_CODE_EXTRA_BODY", thinking_body(model));
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let mut child = command.spawn().map_err(|e| {
            let _ = std::fs::remove_file(&sys_file);
            ModelError::Unavailable(format!("Cannot start Claude Code ({}): {e}", exe.display()))
        })?;
        let stdin = child.stdin.take().ok_or_else(|| ModelError::Unavailable("Claude Code has no input".into()))?;
        let stdout = child.stdout.take().ok_or_else(|| ModelError::Unavailable("Claude Code has no output".into()))?;
        let stderr_tail = Arc::new(StdMutex::new(VecDeque::new()));
        if let Some(stderr) = child.stderr.take() {
            let tail = stderr_tail.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let mut tail = tail.lock().unwrap();
                    tail.push_back(line);
                    if tail.len() > 8 {
                        tail.pop_front();
                    }
                }
            });
        }
        let now = std::time::Instant::now();
        Ok(Self {
            key,
            child,
            stdin,
            lines: BufReader::new(stdout).lines(),
            stderr: stderr_tail,
            sys_file,
            last_used: now,
            ctx_tokens: 0,
            dirty: false,
            used: false,
            task_turns: 0,
            quiet: false,
            patience: None,
            spawn_ms: began.elapsed().as_millis() as u64,
        })
    }

    /// Alive, same model and instructions, not idle too long, context not too big.
    fn reusable(&mut self, key: &str, idle: std::time::Duration, token_limit: u64) -> bool {
        self.key == key
            && (self.task_turns == 0 || self.last_used.elapsed() < idle)
            && self.ctx_tokens <= token_limit
            && matches!(self.child.try_wait(), Ok(None))
    }

    /// Jarvis 1.5.1: Claude Code initialises on its first message, so one tiny throw-away turn is sent right
    /// after the spawn. Its reply is discarded and it is never a task. True when it came back in time.
    async fn warm_up(&mut self, recent: &str) -> bool {
        let began = std::time::Instant::now();
        let text = format!(
            "Warm-up only, not a task: do nothing.{recent} Reply exactly {{\"calls\":[],\"say\":\"\"}}"
        );
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<Call>();
        let mut stream = CallStream::new(tx);
        self.quiet = true;
        let done = tokio::time::timeout(
            std::time::Duration::from_secs(25),
            self.ask(vec![json!({"type":"text","text":text})], &mut stream),
        )
        .await;
        self.quiet = false;
        let ok = matches!(done, Ok(Ok(_)));
        crate::testhook::log_always("brain_warmup_ms", format!("{} ok={ok}", began.elapsed().as_millis()));
        ok
    }

    /// After a cancelled turn: interrupt the reply that may still be running and read up to its `result`,
    /// so the next turn starts on a clean stream. False means the process is not worth keeping.
    async fn settle(&mut self) -> bool {
        if !self.dirty {
            return true;
        }
        let stop = interrupt_line();
        if self.stdin.write_all(stop.as_bytes()).await.is_err() || self.stdin.flush().await.is_err() {
            return false;
        }
        let drain = async {
            while let Ok(Some(line)) = self.lines.next_line().await {
                if serde_json::from_str::<Value>(line.trim()).is_ok_and(|e| e["type"] == "result") {
                    return true;
                }
            }
            false
        };
        let ok = matches!(tokio::time::timeout(std::time::Duration::from_secs(4), drain).await, Ok(true));
        self.dirty = !ok;
        ok
    }

    fn stderr_tail(&self) -> String {
        self.stderr.lock().unwrap().iter().cloned().collect::<Vec<_>>().join(" | ")
    }

    /// Send one user turn, wait for Claude Code's `result` line.
    async fn ask(&mut self, mut content: Vec<Value>, stream: &mut CallStream) -> Result<String, ModelError> {
        // Skydive parity #11: the brain always knows the time.
        content.insert(0, json!({"type":"text","text":format!("Now: {}", local_now())}));
        let line = json!({"type":"user","message":{"role":"user","content":content}}).to_string();
        let sent = async {
            self.stdin.write_all(line.as_bytes()).await?;
            self.stdin.write_all(b"\n").await?;
            self.stdin.flush().await
        }
        .await;
        if let Err(e) = sent {
            return Err(ModelError::Transport(format!("Claude Code stopped: {e}. {}", self.stderr_tail())));
        }
        // Jarvis 1.4.0: the real spoken test splits Claude's time into asking, first words and each action.
        // 1.5.1: and says whether this turn rode a warm process, with the process start-up kept apart from model time.
        let wrote = std::time::Instant::now();
        let warm = self.used;
        let quiet = self.quiet;
        if !quiet {
            crate::testhook::log_always("brain_warm", warm);
            if warm {
                crate::testhook::log_always("brain_startup_ms", 0);
            }
            crate::testhook::log_always("brain_ask", line.len());
        }
        let mut first = true;
        let mut started = warm || quiet;
        // A process on its first turn is still starting up: twice as long.
        let silent_until = self.patience.take().filter(|_| !quiet).map(|p| tokio::time::Instant::now() + if warm { p } else { p * 2 });
        let mut heard = false;
        loop {
            let next = self.lines.next_line();
            let line = match silent_until.filter(|_| !heard) {
                Some(until) => match tokio::time::timeout_at(until, next).await {
                    Ok(line) => line,
                    Err(_) => return Err(ModelError::Transport("Claude went silent".into())),
                },
                None => next.await,
            };
            let line = line
                .map_err(|e| ModelError::Transport(format!("Claude Code output: {e}")))?;
            let Some(line) = line else {
                if let Some(notice) = usage_limit_notice(&self.stderr_tail()) {
                    return Err(ModelError::Unavailable(notice));
                }
                return Err(ModelError::Unavailable(format!(
                    "Claude Code exited. {} (Not signed in? Run 'claude' once and type /login.)",
                    self.stderr_tail()
                )));
            };
            let Ok(event) = serde_json::from_str::<Value>(line.trim()) else { continue };
            if !std::mem::replace(&mut started, true) {
                // First sign of life from a process that had not answered before: spawn + its own start-up.
                crate::testhook::log_always("brain_startup_ms", self.spawn_ms + wrote.elapsed().as_millis() as u64);
            }
            if event["type"] == "stream_event" {
                heard = true;
                let inner = &event["event"];
                if inner["type"] == "message_start" {
                    stream.new_message();
                } else if inner["type"] == "content_block_delta" && inner["delta"]["type"] == "text_delta" {
                    if std::mem::take(&mut first) {
                        if !quiet {
                            crate::testhook::log_always("brain_first_text", "");
                        }
                    }
                    stream.feed(inner["delta"]["text"].as_str().unwrap_or_default());
                    if stream.runaway() && !stream.interrupted {
                        // Stop this reply now, keep the session (Claude Code's own interrupt), then ask again.
                        stream.interrupted = true;
                        crate::testhook::log_always("brain_interrupt", stream.text.len());
                        crate::testhook::log_always("brain_runaway_text", stream.text.chars().take(500).collect::<String>().replace('\n', " "));
                        let _ = self.stdin.write_all(interrupt_line().as_bytes()).await;
                        let _ = self.stdin.flush().await;
                    }
                } else if inner["type"] == "content_block_start" && inner["content_block"]["type"] == "thinking" {
                    crate::testhook::log_always("brain_thinking", "");
                }
                continue;
            }
            if event["type"] == "result" {
                self.used = true;
                self.last_used = std::time::Instant::now();
                let usage = &event["usage"];
                let tokens = ["input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"]
                    .iter()
                    .map(|k| usage[*k].as_u64().unwrap_or(0))
                    .sum::<u64>();
                if tokens > 0 {
                    self.ctx_tokens = tokens;
                }
                if !quiet {
                    self.task_turns += 1;
                    crate::testhook::log_always("brain_model_ms", wrote.elapsed().as_millis());
                }
                if stream.interrupted {
                    return Ok(String::new());
                }
                if event["is_error"].as_bool().unwrap_or(false) {
                    let said = event["result"].as_str().or(event["subtype"].as_str()).unwrap_or("unknown");
                    if thinking_body_rejected(said) && !NO_BETWEEN_TOOLS.swap(true, Ordering::Relaxed) {
                        crate::testhook::log_always("brain_thinking_body_rejected", said);
                    }
                    if let Some(notice) = usage_limit_notice(said) {
                        return Err(ModelError::Unavailable(notice));
                    }
                    return Err(ModelError::Unavailable(format!("Claude Code error: {said}")));
                }
                return Ok(event["result"].as_str().unwrap_or_default().to_owned());
            }
        }
    }
}

/// Skydive parity #13: a Claude plan limit is shown plainly with the reset time and Claude's own words,
/// never as a silent or generic failure. `None` when the text is not about a usage limit.
pub(crate) fn usage_limit_notice(said: &str) -> Option<String> {
    let lower = said.to_ascii_lowercase();
    // A busy server says "not your usage limit": it is not the plan.
    if lower.contains("not your usage limit") || lower.contains("overloaded") {
        return Some("Claude's servers are busy right now. This is not your plan limit; say it again in a minute.".to_owned());
    }
    let is_limit = ["usage limit", "session limit", "weekly limit", "spend limit", "5-hour limit", "limit reached", "out of extra usage"]
        .iter()
        .any(|k| lower.contains(k))
        || lower.contains("hit your") && lower.contains("limit");
    if !is_limit {
        return lower.contains("rate limit").then(|| "Claude is limiting requests right now. Say it again in a minute.".to_owned());
    }
    let which = if lower.contains("spend limit") {
        ": the monthly spend limit is reached"
    } else if lower.contains("weekly limit") {
        " for this week"
    } else if lower.contains("session limit") || lower.contains("5-hour limit") {
        " for this 5-hour session"
    } else {
        " for now"
    };
    // Claude Code's older form is "Claude AI usage limit reached|<unix seconds>".
    let (words, reset) = match said.rsplit_once('|') {
        Some((words, epoch)) if epoch.trim().parse::<u64>().is_ok() => {
            (words.trim(), Some(format!(" Resets {}.", clock_text(epoch.trim().parse().unwrap()))))
        }
        _ => (said.trim(), None),
    };
    let words = words.chars().take(240).collect::<String>();
    Some(format!("Your Claude plan is out of usage{which}.{} Claude said: \"{words}\"", reset.unwrap_or_default()))
}

/// Local date and time, e.g. "Fri 18 Dec 2026, 10:05".
pub(crate) fn local_now() -> String {
    #[cfg(windows)]
    {
        let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
        return civil_text(t.wDayOfWeek as u64, t.wDay as u64, t.wMonth as u64, t.wYear as i64, t.wHour as u64, t.wMinute as u64);
    }
    #[cfg(not(windows))]
    {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        format!("{} UTC", clock_text(secs))
    }
}

fn clock_text(unix: u64) -> String {
    #[cfg(windows)]
    {
        // Shift by the PC's current offset from UTC so the reset time reads as local time.
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
        let local_mins = (t.wHour as i64) * 60 + t.wMinute as i64;
        let utc_mins = (now / 60).rem_euclid(1440);
        let mut offset = local_mins - utc_mins;
        if offset > 840 { offset -= 1440; }
        if offset < -720 { offset += 1440; }
        return utc_text((unix as i64 + offset * 60).max(0) as u64);
    }
    #[cfg(not(windows))]
    {
        utc_text(unix)
    }
}

fn utc_text(unix: u64) -> String {
    let days = unix / 86_400;
    let rem = unix % 86_400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u64;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u64;
    let year = yoe + era * 400 + i64::from(month <= 2);
    civil_text((days + 4) % 7, day, month, year, rem / 3600, (rem % 3600) / 60)
}

fn civil_text(weekday: u64, day: u64, month: u64, year: i64, hour: u64, minute: u64) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!(
        "{} {} {} {}, {:02}:{:02}",
        DAYS[(weekday % 7) as usize],
        day,
        MONTHS[((month + 11) % 12) as usize],
        year,
        hour,
        minute
    )
}

/// What the Messages-API-shaped turn becomes for Claude Code: tool results turn into plain text, images
/// and text pass through.
fn user_content(turn: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    for message in turn {
        match &message["content"] {
            Value::String(text) => out.push(json!({"type":"text","text":text})),
            Value::Array(blocks) => {
                for block in blocks {
                    if block["type"] == "tool_result" {
                        let result = block["content"].as_str().map(str::to_owned).unwrap_or_else(|| block["content"].to_string());
                        out.push(json!({"type":"text","text":format!("Result of your action: {result}")}));
                    } else {
                        out.push(block.clone());
                    }
                }
            }
            _ => {}
        }
    }
    if out.is_empty() {
        out.push(json!({"type":"text","text":"Continue."}));
    }
    out
}

/// `{"say": "...", "calls": [{"name": "...", "args": {...}}]}` -> a Reply. Anything that is not that shape
/// is taken as Claude talking, with no actions: the task ends and the person sees the words.
/// Jarvis 1.5.1 (Suite K1/K3/K12, real Claude after a thinking block): the reply came back as
/// `<parameter name="calls">[...]</parameter> <parameter name="say">...</parameter>`; Jarvis read it as plain words
/// and ended the task with nothing done. That form is turned back into the JSON object it stands for.
fn parameter_form(text: &str) -> Option<String> {
    let grab = |name: &str| -> Option<String> {
        let open = format!("<parameter name=\"{name}\">");
        let start = text.find(&open)? + open.len();
        let end = text[start..].find("</parameter>").map_or(text.len(), |e| start + e);
        Some(text[start..end].trim().to_owned())
    };
    let calls = grab("calls")?;
    let calls: Value = serde_json::from_str(&calls).ok()?;
    let mut object = json!({"calls": calls, "say": grab("say").unwrap_or_default()});
    if grab("final").is_some_and(|f| f.eq_ignore_ascii_case("true")) {
        object["final"] = json!(true);
    }
    Some(object.to_string())
}

/// Jarvis 1.5.34 (1.5.32 K2 round: Claude wrote the rocket's JSON with one `}` missing before the last `]`; the reply
/// was shown as raw text, nothing was drawn, and the earlier `clear` had already wiped the first rocket).
/// FIX-CLASS brain-json-one-bracket-off: a closer that does not match the open bracket closes the objects left open
/// first, and a closer with no opener is dropped, so a nearly right reply still runs. OWNER: models/brain/cli.rs
/// TEST: cargo test --lib bracket_repair
pub(super) fn repair_brackets(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut stack: Vec<char> = Vec::new();
    let (mut in_string, mut escape) = (false, false);
    for c in text.chars() {
        if in_string {
            out.push(c);
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                out.push(c);
            }
            '{' | '[' => {
                stack.push(c);
                out.push(c);
            }
            '}' | ']' => {
                let want = if c == '}' { '{' } else { '[' };
                if !stack.contains(&want) {
                    continue;
                }
                while let Some(top) = stack.pop() {
                    if top == want {
                        out.push(c);
                        break;
                    }
                    out.push(if top == '{' { '}' } else { ']' });
                }
            }
            _ => out.push(c),
        }
    }
    out
}

pub(super) fn parse_reply(text: &str) -> Reply {
    let normalised = parameter_form(text);
    let text = normalised.as_deref().unwrap_or(text);
    let mut reply = Reply::default();
    let parsed = text.find('{').zip(text.rfind('}')).and_then(|(a, b)| (a < b).then(|| &text[a..=b])).and_then(|j| {
        serde_json::from_str::<Value>(j).ok().or_else(|| serde_json::from_str::<Value>(&repair_brackets(j)).ok())
    });
    let Some(object) = parsed else {
        if let Some(xml) = parse_invoke(text) {
            return xml;
        }
        reply.text = text.trim().to_owned();
        return reply;
    };
    reply.text = object["say"].as_str().unwrap_or_default().to_owned();
    reply.finish = object["final"].as_bool().unwrap_or(false);
    if let Some(calls) = object["calls"].as_array() {
        for (index, call) in calls.iter().enumerate() {
            let Some(name) = call["name"].as_str() else { continue };
            let args = call_args(call);
            reply.calls.insert(
                index as u64,
                Call {
                    id: format!("cli-{}", NEXT_CALL.fetch_add(1, Ordering::Relaxed)),
                    name: name.to_owned(),
                    arguments: args.to_string(),
                },
            );
        }
    }
    reply
}


/// Jarvis 1.4.0: finds each complete object inside the reply's top-level "calls" array while the reply is
/// still streaming, so an action can run before Claude has finished writing the rest. Pure byte scanner
/// over the text so far: strings and escapes are respected, so a brace inside typed text never counts.
#[derive(Default)]
pub(super) struct CallScanner {
    buf: String,
    pos: usize,
    stack: Vec<u8>,
    in_string: bool,
    escape: bool,
    string_start: usize,
    last_key: String,
    calls_array: bool,
    call_start: Option<usize>,
    /// 1.5.7: the top-level "calls" array has closed: no further action follows in this reply.
    pub closed: bool,
}

impl CallScanner {
    /// 1.6.5: the call object still being written, if any (its text so far).
    pub fn open_call(&self) -> Option<&str> {
        self.call_start.map(|start| &self.buf[start..])
    }

    /// Adds streamed text; returns the call objects (JSON text) completed by it, in order.
    pub fn feed(&mut self, text: &str) -> Vec<String> {
        self.buf.push_str(text);
        let mut done = Vec::new();
        let bytes = self.buf.as_bytes();
        while self.pos < bytes.len() {
            let i = self.pos;
            let c = bytes[i];
            self.pos += 1;
            if self.in_string {
                if self.escape {
                    self.escape = false;
                } else if c == b'\\' {
                    self.escape = true;
                } else if c == b'"' {
                    self.in_string = false;
                    if self.stack.len() == 1 {
                        self.last_key = self.buf[self.string_start..i].to_owned();
                    }
                }
                continue;
            }
            if self.stack.is_empty() {
                // Text before the object (a code fence, a stray word) is skipped.
                if c == b'{' {
                    self.stack.push(c);
                }
                continue;
            }
            match c {
                b'"' => {
                    self.in_string = true;
                    self.string_start = i + 1;
                }
                b'[' => {
                    if self.stack.len() == 1 {
                        self.calls_array = self.last_key == "calls";
                    }
                    self.stack.push(c);
                }
                b'{' => {
                    if self.calls_array && self.stack == [b'{', b'['] {
                        self.call_start = Some(i);
                    }
                    self.stack.push(c);
                }
                b'}' | b']' => {
                    // FIX-CLASS brain-json-one-bracket-off (1.5.34): same repair as repair_brackets, while streaming:
                    // a closer with no opener is ignored; a mismatched one first closes the objects left open.
                    let want = if c == b'}' { b'{' } else { b'[' };
                    if !self.stack.contains(&want) {
                        continue;
                    }
                    while let Some(top) = self.stack.pop() {
                        let closer = if top == b'{' { b'}' } else { b']' };
                        let implicit = top != want;
                        if closer == b'}' && self.calls_array && self.stack == [b'{', b'['] {
                            if let Some(start) = self.call_start.take() {
                                done.push(format!("{}}}", &self.buf[start..i]));
                            }
                        }
                        if closer == b']' && self.stack.len() == 1 {
                            if self.calls_array {
                                self.closed = true;
                            }
                            self.calls_array = false;
                        }
                        if !implicit {
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
        done
    }
}

/// 1.6.5: the SVG text written so far in an unfinished draw call (`{"name":"draw","args":{"svg":"...`), unescaped.
/// 1.6.8: (number of closed elements, byte offset just past the last one) in a partial SVG.
/// FIX-CLASS call-args-beside-name (1.6.26, rounds 50710167200 and 50713816996 K2: "draw today's weather" got
/// {"name":"open_url", ...} with no "args", read as {} and refused "target must be a string"; the session paused and
/// nothing was drawn): a call's arguments are "args", else "arguments"/"input"/"parameters", else the call's own other
/// fields. OWNER: brain/cli.rs TEST: cargo test --lib call_args_
pub(super) fn call_args(call: &Value) -> Value {
    for k in ["args", "arguments", "input", "parameters"] {
        match &call[k] {
            Value::Null => continue,
            Value::String(t) => return serde_json::from_str::<Value>(t).ok().filter(Value::is_object).unwrap_or_else(|| Value::String(t.clone())),
            v => return v.clone(),
        }
    }
    let mut rest = call.as_object().cloned().unwrap_or_default();
    rest.remove("name");
    Value::Object(rest)
}

#[cfg(test)]
mod call_args_tests {
    use serde_json::json;
    #[test]
    fn call_args_found_wherever_they_are() {
        assert_eq!(super::call_args(&json!({"name":"open_url","args":{"url":"u"}})), json!({"url":"u"}));
        assert_eq!(super::call_args(&json!({"name":"open_url","url":"u"})), json!({"url":"u"}));
        assert_eq!(super::call_args(&json!({"name":"open_url","arguments":"{\"url\":\"u\"}"})), json!({"url":"u"}));
        assert_eq!(super::call_args(&json!({"name":"stop"})), json!({}));
    }
}

/// A preview of an SVG still being written: any `url(#id)` whose id is not in the text yet (a gradient in a <defs>
/// that comes later) becomes a flat grey, so the shape shows now instead of drawing as nothing.
pub(super) fn preview_fill_missing(svg: &str) -> String {
    let mut out = String::with_capacity(svg.len());
    let mut rest = svg;
    while let Some(a) = rest.find("url(#") {
        out.push_str(&rest[..a]);
        let after = &rest[a + 5..];
        match after.find(')') {
            Some(e) => {
                let id = &after[..e];
                let defined = svg.contains(&format!("id=\"{id}\"")) || svg.contains(&format!("id='{id}'"));
                if defined { out.push_str(&rest[a..a + 5 + e + 1]) } else { out.push_str("#9aa0a6") }
                rest = &after[e + 1..];
            }
            None => {
                out.push_str(&rest[a..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

pub(super) fn preview_cut(svg: &str) -> (usize, usize) {
    let mut parts = 0;
    let mut cut = 0;
    let b = svg.as_bytes();
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] == b'/' && b[i + 1] == b'>' {
            parts += 1;
            cut = i + 2;
            i += 2;
        } else if b[i] == b'<' && b[i + 1] == b'/' {
            match svg[i..].find('>') {
                Some(e) => {
                    parts += 1;
                    cut = i + e + 1;
                    i += e + 1;
                }
                None => break,
            }
        } else {
            i += 1;
        }
    }
    (parts, cut)
}

pub(super) fn partial_draw_svg(open: &str) -> Option<String> {
    let name_at = open.find("\"name\"")?;
    let after_name = open[name_at + 6..].trim_start().strip_prefix(':')?.trim_start();
    if !after_name.starts_with("\"draw\"") {
        return None;
    }
    let key = open.find("\"svg\"")?;
    let rest = open[key + 5..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    // Up to the closing quote if it already came, else all of it minus a cut-off escape.
    let mut end = rest.len();
    let b = rest.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'"' => {
                end = i;
                break;
            }
            _ => i += 1,
        }
    }
    let mut body = &rest[..end.min(rest.len())];
    for _ in 0..7 {
        if let Ok(text) = serde_json::from_str::<String>(&format!("\"{body}\"")) {
            return Some(text);
        }
        let mut cut = body.len().saturating_sub(1);
        while cut > 0 && !body.is_char_boundary(cut) {
            cut -= 1;
        }
        body = &body[..cut];
    }
    None
}

/// The calls of one reply, sent on as each completes; `finish` lines the final parse up with what went out.
pub(super) struct CallStream {
    scanner: CallScanner,
    tx: tokio::sync::mpsc::UnboundedSender<Call>,
    sent: Vec<Call>,
    broken: bool,
    /// Everything Claude wrote this turn, and how far the XML reader has got through it.
    text: String,
    xml_at: usize,
    /// An `<invoke>` that is no real action (e.g. `<invoke name="x">` repeated, seen looping for 26-67 s).
    junk: bool,
    /// Jarvis stopped this reply (`interrupt`): only the calls already sent count.
    pub interrupted: bool,
    /// A real XML action (`<invoke>` with parameters) was read while streaming: the reply's calls came that way.
    xml_seen: bool,
    /// Empty `<invoke>` blocks seen this reply.
    empty_invokes: u32,
    /// The reply ran past MAX_CALLS actions (a loop of waits 'to animate'): the rest is dropped.
    capped: bool,
    /// 1.5.7: told once when no further action can follow (the calls array closed, or the reply ended).
    end: Option<tokio::sync::mpsc::UnboundedSender<()>>,
    end_sent: bool,
    /// 1.5.7: counts the actions sent, so a caller can tell afterwards whether any went out.
    counter: Option<Arc<std::sync::atomic::AtomicUsize>>,
    /// 1.6.5: closed parts of the draw call being written that are already on screen as a preview.
    preview_parts: usize,
    preview_at: Option<std::time::Instant>,
    /// Where previews go (the overlay in the app; a list in tests).
    preview_sink: Option<fn(Vec<crate::overlay::OverlayShape>) -> bool>,
}

const RETRY_FORMAT: &str = "Your last reply was not in the required format, so nothing was done. Reply again now with ONE JSON \
object only, calls first: {\"calls\": [{\"name\": \"<tool>\", \"args\": {...}}], \"say\": \"...\"}. No XML, no <invoke>.";

/// FIX-CLASS reply-loops-calls-to-animate (7b5c0, 19 Dec 2026; real-Claude CI: 'A rocket.' made 40+ wait calls in a row
/// to fake animation, holding the task for minutes): the prompt says 1 to 8 actions; a reply running past this many is cut.
/// OWNER: brain/cli.rs CallStream TEST: cargo test --lib calls_past_the_cap
const MAX_CALLS: usize = 16;

/// Longest reply text with no action in it before the reply is treated as off the rails.
const RUNAWAY_CHARS: usize = 1500;
/// 1.6.1: room for one SVG drawing call.
const DRAW_CHARS: usize = 60_000;

impl CallStream {
    pub fn new(tx: tokio::sync::mpsc::UnboundedSender<Call>) -> Self {
        Self { scanner: CallScanner::default(), tx, sent: Vec::new(), broken: false, text: String::new(), xml_at: 0, junk: false, interrupted: false, capped: false, xml_seen: false, empty_invokes: 0, end: None, end_sent: false, counter: None, preview_parts: 0, preview_at: None, preview_sink: Some(crate::overlay::preview_parts) }
    }

    #[cfg(test)]
    pub fn preview_to(mut self, sink: fn(Vec<crate::overlay::OverlayShape>) -> bool) -> Self {
        self.preview_sink = Some(sink);
        self
    }

    /// 1.6.5 (Joel 20 Dec 2026: "shapes appear while Claude is still writing"; the rocket took ~4.7 s to show, most of
    /// it Claude writing the SVG): while a draw call streams, every time another part closes (`</g>` or a self-closed
    /// element at the top) the picture so far goes on screen. The finished call replaces it by the same names.
    /// OWNER: brain/cli.rs CallStream TEST: cargo test --lib preview_parts_
    fn feed_preview(&mut self) {
        let Some(sink) = self.preview_sink else { return };
        let Some(open) = self.scanner.open_call() else {
            self.preview_parts = 0;
            return;
        };
        let Some(svg) = partial_draw_svg(open) else { return };
        // FIX-CLASS preview-waits-for-whole-part (1.6.8, K2 first shape 3.07-3.65 s vs 2 s bar): a preview step is
        // every closed element (a finished <path/>, <circle/>, ... or </g>), not only a whole named part, so the first
        // shape shows as soon as it is written; mend() closes the part still being written.
        // OWNER: brain/cli.rs feed_preview TEST: cargo test --lib preview_parts_
        let (parts, cut) = preview_cut(&svg);
        if parts <= self.preview_parts || self.preview_at.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(120)) {
            return;
        }
        // FIX-CLASS preview-blank-until-defs-written (1.6.11, K2 first shape 3.04 s vs 2 s bar: the 1.6.8 round's first
        // preview came at parts=10 objects=1, ten <defs>/<stop/> elements written before anything visible): the prompt
        // puts <defs> after the first group, and a shape whose url(#id) is not written yet previews in a flat colour.
        // OWNER: brain/cli.rs feed_preview TEST: cargo test --lib preview_parts_
        let early = preview_fill_missing(&svg[..cut]);
        let Ok(shapes) = tools::svg_draw(&json!({"svg": &early, "preview": true})) else { return };
        self.preview_parts = parts;
        self.preview_at = Some(std::time::Instant::now());
        crate::testhook::log_always("svg_preview", format!("parts={parts} objects={}", shapes.len()));
        sink(shapes);
    }

    pub fn with_end(mut self, end: tokio::sync::mpsc::UnboundedSender<()>) -> Self {
        self.end = Some(end);
        self
    }

    pub fn counted(mut self, counter: Arc<std::sync::atomic::AtomicUsize>) -> Self {
        self.counter = Some(counter);
        self
    }

    fn signal_end(&mut self) {
        if !std::mem::replace(&mut self.end_sent, true)
            && let Some(end) = &self.end
        {
            let _ = end.send(());
        }
    }

    /// True when this reply should be stopped now: a fake action, or a long reply with no action in it.
    pub fn runaway(&self) -> bool {
        // 1.6.1 (K2, Windows round 50565631467): an SVG drawing is a long call by nature; cutting it at 1,500 characters
        // as a "runaway" lost the rocket three times (21 s) before a short one got through. A reply that is writing a
        // draw or edit_drawing call gets room for the whole picture.
        // A call still being written (a long `text`) or a long "say" after the calls list closed is not off the rails either.
        let cap = if self.scanner.open_call().is_some() || self.scanner.closed || self.text.contains("\"draw\"") || self.text.contains("edit_drawing") || self.text.contains("<svg") { DRAW_CHARS } else { RUNAWAY_CHARS };
        self.capped || self.junk || (self.sent.is_empty() && self.text.len() > cap)
    }

    fn send(&mut self, name: String, args: Value) {
        let call = Call { id: format!("cli-{}", NEXT_CALL.fetch_add(1, Ordering::Relaxed)), name, arguments: args.to_string() };
        crate::testhook::log_always("brain_call", &call.name);
        let _ = self.tx.send(call.clone());
        if let Some(counter) = &self.counter {
            counter.fetch_add(1, Ordering::SeqCst);
        }
        self.sent.push(call);
    }

    /// XML-style actions, each sent as soon as its `</invoke>` arrives; one that is not a real action marks junk.
    fn feed_xml(&mut self) {
        while let Some(start) = self.text[self.xml_at..].find("<invoke").map(|i| i + self.xml_at) {
            let Some(end) = self.text[start..].find("</invoke>").map(|i| i + start + "</invoke>".len()) else { return };
            self.xml_at = end;
            let block = self.text[start..end].to_owned();
            // 1.5.1 (Suite K run 50431741318 K3: 4 replies began `<invoke name="x"> </invoke>` and then the JSON; each was
            // stopped as junk and re-asked, ~2.5 s lost, and twice in a row ended 'garbled'): an empty block is skipped.
            // Two of them, or one after a real action, is still the 18 Dec 26-67 s loop: junk.
            if !block.contains("<parameter") {
                self.empty_invokes += 1;
                if self.empty_invokes >= 2 || !self.sent.is_empty() {
                    self.junk = true;
                }
                continue;
            }
            self.xml_seen = true;
            match parse_invoke(&block).and_then(|r| r.calls.into_values().next()) {
                Some(call) if call.args().ok().is_some_and(|a| tools::update(&call.name, a).is_ok()) => {
                    let args = call.args().unwrap_or_default();
                    self.send(call.name, args);
                }
                _ => self.junk = true,
            }
        }
    }

    /// A retried request starts a new message: anything not yet sent is forgotten. Once something went out,
    /// streaming stops and the rest comes from the final reply.
    pub fn new_message(&mut self) {
        if self.sent.is_empty() {
            self.scanner = CallScanner::default();
        } else {
            self.broken = true;
        }
    }

    pub fn feed(&mut self, text: &str) {
        self.text.push_str(text);
        if self.broken {
            return;
        }
        if self.text.contains("<invoke") {
            self.feed_xml();
            if self.xml_seen || self.junk {
                return;
            }
        }
        for object in self.scanner.feed(text) {
            if self.sent.len() >= MAX_CALLS {
                self.capped = true;
                return;
            }
            let Ok(value) = serde_json::from_str::<Value>(&object) else {
                self.broken = true;
                return;
            };
            let Some(name) = value["name"].as_str() else {
                self.broken = true;
                return;
            };
            let args = call_args(&value);
            self.send(name.to_owned(), args);
        }
        if !self.broken && !self.capped {
            self.feed_preview();
        }
        if self.scanner.closed && !self.broken && !self.xml_seen && !self.junk {
            self.signal_end();
        }
    }

    /// The whole reply as parsed at the end: the calls already sent keep their ids and the rest go out now.
    pub fn finish(self, mut parsed: Reply) -> Reply {
        let rest: Vec<Call> = if self.interrupted || self.xml_seen {
            // XML calls were all read while streaming (junk ones are never run).
            Vec::new()
        } else {
            parsed.calls.into_values().skip(self.sent.len()).collect()
        };
        if self.interrupted || self.xml_seen {
            parsed.text = self.text.split("<invoke").next().unwrap_or_default().trim().to_owned();
        }
        if self.capped {
            parsed.text = "That was more steps than I can queue at once.".into();
        }
        if self.interrupted && self.sent.is_empty() {
            parsed.text = "Couldn't do it: Claude's reply came back garbled twice. Please say it again.".into();
        }
        let mut calls = self.sent;
        for call in rest {
            let _ = self.tx.send(call.clone());
            if let Some(counter) = &self.counter {
                counter.fetch_add(1, Ordering::SeqCst);
            }
            calls.push(call);
        }
        if !self.end_sent
            && let Some(end) = &self.end
        {
            let _ = end.send(());
        }
        parsed.calls = calls.into_iter().enumerate().map(|(i, c)| (i as u64, c)).collect();
        parsed
    }
}

/// Claude sometimes writes its actions as `<invoke name="x"><parameter name="k">v</parameter></invoke>`
/// instead of the JSON it was asked for. Read them rather than ending the task on them.
fn parse_invoke(text: &str) -> Option<Reply> {
    if !text.contains("<invoke name=\"") {
        return None;
    }
    let mut reply = Reply::default();
    reply.text = text[..text.find("<invoke").unwrap_or(0)].trim().to_owned();
    for (index, block) in text.split("<invoke name=\"").skip(1).enumerate() {
        let name = block.split('"').next()?.to_owned();
        let body = block.split("</invoke>").next().unwrap_or(block);
        let mut args = serde_json::Map::new();
        for param in body.split("<parameter name=\"").skip(1) {
            let key = param.split('"').next()?.to_owned();
            let value = param.split_once('>')?.1.split("</parameter>").next()?.trim();
            args.insert(key, serde_json::from_str(value).unwrap_or_else(|_| Value::String(value.to_owned())));
        }
        reply.calls.insert(
            index as u64,
            Call { id: format!("cli-{}", NEXT_CALL.fetch_add(1, Ordering::Relaxed)), name, arguments: Value::Object(args).to_string() },
        );
    }
    Some(reply)
}

/// One finished or running task, for the state line.
#[derive(Clone, Debug)]
struct TaskNote {
    words: String,
    outcome: String,
    /// What was done on it, in order (actions, their results, words he added): what a replacement process is told.
    log: Vec<String>,
}

/// How `chat::steer_note` begins: words he added to the task already running, sent as a turn of their own.
const ADD_ON: &str = "While you were working the user added";

/// The words he added, without the instructions `steer_note` wraps round them.
fn added_words(note: &str) -> &str {
    note.split_once("then say what you did: ").map_or(note, |(_, words)| words)
}

/// The lines a later turn of a task adds to its log: results of actions, and words he added.
fn turn_log(content: &[Value]) -> Vec<String> {
    content
        .iter()
        .filter_map(|block| block["text"].as_str())
        .filter_map(|text| {
            if text.starts_with("Result of your action: ") {
                Some(short(text, 200))
            } else {
                text.starts_with(ADD_ON).then(|| format!("He added: {}", added_words(text)))
            }
        })
        .collect()
}

/// What a process is told about the task it is joining part-way. `reset`: it has seen none of it.
fn task_recap(note: &TaskNote, reset: bool) -> Value {
    let lead = if reset {
        "(Your memory was just reset in the middle of this task: you have seen none of its earlier steps or screenshots.) "
    } else {
        ""
    };
    let done = if note.log.is_empty() { "nothing yet".to_owned() } else { note.log.join("\n- ") };
    json!({"type":"text","text":format!(
        "{lead}THE TASK HE ASKED FOR: {}\nAlready done on it, in order. These are finished: do NOT do any of them again.\n- {done}\nCarry on from there. If you need to see the whole screen, call inspect with no target first.\n{}",
        note.words,
        super::memory::header()
    )})
}

#[derive(Default)]
struct Slot {
    proc: Option<Proc>,
    /// A turn holds the process right now (it is out of `proc` while it runs).
    busy: bool,
    /// A fresh process is having its warm-up turn; a task that arrives waits for it.
    warming: bool,
    /// Bumped at every task end; an idle timer only fires if nothing happened since it was armed.
    epoch: u64,
    /// Whether the last task's first turn rode an already-answered process (what `brain_warm` logs).
    last_warm: Option<bool>,
    /// The recent tasks. Kept only in the Full lane's slot: both lanes read and write them there.
    tasks: VecDeque<TaskNote>,
}

/// Jarvis 1.5.7 (A2/A3): two warm Claude Code processes, one per lane. Same program, same prompt, same plan: only
/// the model differs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lane {
    /// The chosen model (Sonnet by default): anything multi-step, drawing, a question or doubtful.
    Full,
    /// Haiku: a short one-step command (open, close, switch, scroll, volume).
    Fast,
}

/// The model of the fast lane.
const FAST_MODEL: &str = "haiku";

/// Words that start a one-step command, and what may follow for the ones that need a second word.
const FAST_VERBS: &[&str] = &[
    "open", "launch", "close", "switch", "scroll", "minimize", "minimise", "maximize", "maximise", "mute", "unmute", "volume",
    "refresh", "reload", "zoom", "go", "show", "new", "next", "previous", "turn", "press", "page", "lower", "raise", "increase", "decrease",
];
/// Any of these words means more than one step, a question, a reference to earlier context, steering or drawing: Full lane.
const NOT_FAST: &[&str] = &[
    "and", "then", "also", "after", "before", "both", "all", "every", "each", "twice", "again", "once", "while", "until",
    "it", "that", "this", "them", "those", "these", "there", "same", "undo", "stop", "cancel", "pause", "wait", "actually",
    "no", "not", "dont", "don't", "draw", "animate", "annotate", "circle", "highlight", "write", "type", "message", "send",
    "search", "find", "look", "play", "click", "tell", "say", "why", "what", "how", "who", "when", "where", "which",
];
const QUESTION_STARTS: &[&str] = &["is", "are", "do", "does", "did", "can", "could", "would", "will", "should", "have", "has", "am", "was", "were"];
const FILLER: &[&str] = &["hey", "ok", "okay", "jarvis", "please", "just", "now"];

/// Is this spoken task one short step for the fast lane, or the Full lane's job? Pure; false negatives are free (the
/// Full lane does everything), a false positive costs one retry on the Full lane at worst.
pub(super) fn classify_lane(words: &str) -> Lane {
    let lower = words.to_lowercase();
    if lower.contains('?') || lower.contains(',') || lower.starts_with("while you were working") {
        return Lane::Full;
    }
    let mut tokens: Vec<&str> = lower
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| matches!(c, '.' | '!' | '"' | '\'' | '“' | '”' | ';' | ':')))
        .filter(|w| !w.is_empty())
        .collect();
    while tokens.first().is_some_and(|w| FILLER.contains(w)) {
        tokens.remove(0);
    }
    while tokens.last().is_some_and(|w| FILLER.contains(w)) {
        tokens.pop();
    }
    let (Some(first), true) = (tokens.first().copied(), (1..=7).contains(&tokens.len())) else { return Lane::Full };
    if QUESTION_STARTS.contains(&first) || !FAST_VERBS.contains(&first) {
        return Lane::Full;
    }
    if tokens.iter().any(|w| NOT_FAST.contains(w)) {
        return Lane::Full;
    }
    let second = tokens.get(1).copied().unwrap_or_default();
    let ok = match first {
        "go" => matches!(second, "to" | "back" | "forward" | "home"),
        "show" => second == "desktop" || second == "the" && tokens.get(2) == Some(&"desktop"),
        "new" => matches!(second, "tab" | "window"),
        "next" | "previous" => matches!(second, "tab" | "window"),
        "turn" => tokens.iter().any(|w| matches!(*w, "up" | "down" | "off" | "on")) && tokens.iter().any(|w| matches!(*w, "volume" | "sound" | "music")),
        "page" => matches!(second, "down" | "up"),
        "press" => tokens.len() <= 3,
        "lower" | "raise" | "increase" | "decrease" => tokens.iter().any(|w| matches!(*w, "volume" | "sound")),
        _ => true,
    };
    if ok { Lane::Fast } else { Lane::Full }
}

/// 1.6.16: the live brain, so the wake shortcut can warm it without a task.
static LIVE: std::sync::Mutex<Option<std::sync::Weak<CliBrain>>> = std::sync::Mutex::new(None);

pub(super) fn remember(brain: &std::sync::Arc<CliBrain>) {
    *LIVE.lock().unwrap() = Some(std::sync::Arc::downgrade(brain));
}

pub(super) fn wake() {
    let brain = LIVE.lock().unwrap().as_ref().and_then(std::sync::Weak::upgrade);
    if let Some(brain) = brain {
        crate::testhook::log_always("brain_wake", "shortcut");
        brain.prewarm();
    }
}

pub(super) struct CliBrain {
    exe: PathBuf,
    profile_model: Option<String>,
    /// Jarvis 1.5.1 (Joel 19 Dec 2026: "it didn't hear me", "do you understand the task?" got no context): ONE warm
    /// Claude Code process for the whole working stretch, started before the first task. Keyed by model +
    /// standing instructions so a settings change is never served by a stale process.
    /// 1.5.7: this is the Full lane; it also holds the recent-task list both lanes share.
    slot: Arc<StdMutex<Slot>>,
    /// 1.5.7 (A3): the Haiku lane's own warm process.
    fast_slot: Arc<StdMutex<Slot>>,
    /// 1.5.7 (A2): the fast lane is in use at all (off in unit tests unless asked for; JARVIS_NO_FAST_LANE=1 and the
    /// `fast_lane = false` setting turn it off in the real program).
    fast_lane: bool,
    /// The lane the task now running was started on; its later turns (tool results) stay there.
    lane: Arc<StdMutex<Lane>>,
    idle_reset: std::time::Duration,
    token_reset: u64,
}

/// Holds the warm process for the length of one turn. Dropped mid-turn (Stop, take-over) it hands the
/// process back marked `dirty`, so the next turn interrupts the old reply first; the process is NOT killed.
struct Lease {
    slot: Arc<StdMutex<Slot>>,
    /// Where the recent tasks live (the Full lane's slot).
    tasks_slot: Arc<StdMutex<Slot>>,
    proc: Option<Proc>,
}

impl Lease {
    fn proc(&mut self) -> &mut Proc {
        self.proc.as_mut().expect("lease holds a process")
    }

    /// The turn ended cleanly: give the process back, or let it go when its context has grown too big.
    fn finish(mut self, token_reset: u64) -> bool {
        let keep = self.proc.take().filter(|p| p.ctx_tokens <= token_reset);
        let kept = keep.is_some();
        let mut slot = self.slot.lock().unwrap();
        slot.proc = keep;
        slot.busy = false;
        kept
    }

    /// The process failed: forget it, the next task starts a new one.
    fn discard(mut self) {
        self.proc = None;
        self.slot.lock().unwrap().busy = false;
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(mut proc) = self.proc.take() {
            proc.dirty = true;
            {
                let mut tasks = self.tasks_slot.lock().unwrap();
                if let Some(last) = tasks.tasks.back_mut() {
                    last.outcome = "stopped by the person before it finished".into();
                }
            }
            let mut slot = self.slot.lock().unwrap();
            slot.proc = Some(proc);
            slot.busy = false;
        }
    }
}

/// The turn's first block is the person's words (not a tool result): a new task.
fn task_words(turn: &[Value]) -> Option<String> {
    let first = turn.first()?;
    match &first["content"] {
        Value::String(text) => Some(text.clone()),
        Value::Array(blocks) => {
            let b = blocks.first()?;
            (b["type"] == "text").then(|| b["text"].as_str().unwrap_or_default().to_owned())
        }
        _ => None,
    }
}

fn short(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max { flat } else { format!("{}...", flat.chars().take(max).collect::<String>()) }
}

/// 1.6.56 (FIX-CLASS drawing-asks-forgotten, FOUNDER-RULE Joel 24 Dec 2026: "If I say 'ultra realistic' it needs to be
/// ultra realistic ... it would change things I didn't ask it to change"): while a drawing is up, every ask he made in
/// the recent tasks goes with the turn in full as standing requirements, and only what the new words name may change.
fn drawing_asks(recent: &VecDeque<TaskNote>) -> String {
    let asks = recent.iter().map(|t| format!("\"{}\"", short(&t.words, 300))).collect::<Vec<_>>();
    let mut out = String::new();
    if !asks.is_empty() {
        out.push_str(&format!("STANDING ASKS for this drawing (every one still holds, quality words like realistic, smooth, no floating, like the film included, unless he took it back): {}\n", asks.join("; ")));
    }
    out.push_str("CHANGE ONLY WHAT HIS NEW WORDS NAME: every part, colour, shape and motion he did not mention stays exactly as it is (edit_drawing those parts only). If his new words are unclear, ask one short question and change nothing.\n");
    out
}

/// The turn Claude Code sees for a new task: marked NEW, with the recent tasks and how they ended.
fn new_task_content(turn: &[Value], words: &str, recent: &VecDeque<TaskNote>, fresh: bool) -> Vec<Value> {
    let mut content = user_content(turn);
    let mut header = String::new();
    if !recent.is_empty() {
        let list = recent
            .iter()
            .map(|t| format!("\"{}\" -> {}", short(&t.words, 160), short(&t.outcome, 160)))
            .collect::<Vec<_>>()
            .join("; ");
        header = if fresh {
            format!("(Your memory was just reset; these recent tasks are all you know of the past.) Recent tasks, oldest first: {list}\n")
        } else {
            format!("Recent tasks, oldest first: {list}\n")
        };
    }
    // 1.6.34: what Jarvis has learned about him goes with every task (memory.rs).
    header.push_str(&super::memory::header());
    // 1.6.0: the named drawings on screen, so "make the kart red" edits the kart by name.
    let drawn = crate::overlay::svgart::current_summary();
    if !drawn.is_empty() {
        header.push_str(&drawn);
        header.push('\n');
        header.push_str(&drawing_asks(recent));
    }
    // 1.5.0 (FOUNDER-RULE Joel 19 Dec 2026): a reply to Jarvis's own question is the answer to it.
    if recent.back().is_some_and(|t| t.outcome.contains('?')) {
        header.push_str("Your last words to him were a QUESTION. If what he says now can answer it, it IS his answer: carry out the earlier request with it. Never reply \"Not a task, ignored\" to an answer.\n");
    }
    let marked = format!(
        "{header}NEW TASK (earlier tasks in this conversation are context; 'it', 'both tabs', 'that page' refer to them): {words}"
    );
    if let Some(block) = content.first_mut().filter(|b| b["type"] == "text") {
        block["text"] = Value::String(marked);
    } else {
        content.insert(0, json!({"type":"text","text":marked}));
    }
    content
}

/// Everything needed to start and warm one replacement process.
struct WarmPlan {
    exe: PathBuf,
    model: String,
    key: String,
    slot: Arc<StdMutex<Slot>>,
    tasks_slot: Arc<StdMutex<Slot>>,
    idle: std::time::Duration,
    limit: u64,
}

/// A spawned process whose warm-up turn has not run yet; the slot is marked `warming` until `finish`.
struct WarmJob {
    proc: Proc,
    slot: Arc<StdMutex<Slot>>,
    recent: String,
}

impl WarmPlan {
    /// Spawn the process unless a good one is already there or a turn is using it.
    fn begin(&self) -> Option<WarmJob> {
        self.start(false)
    }

    /// The idle period ran out: replace the stale process even though a task once used it.
    fn begin_forced(&self) -> Option<WarmJob> {
        self.start(true)
    }

    fn start(&self, replace_stale: bool) -> Option<WarmJob> {
        let done: Vec<String> = self
            .tasks_slot
            .lock()
            .unwrap()
            .tasks
            .iter()
            .filter(|t| t.outcome != "(still running)")
            .map(|t| format!("\"{}\" -> {}", short(&t.words, 120), short(&t.outcome, 120)))
            .collect();
        let mut slot = self.slot.lock().unwrap();
        if slot.busy || slot.warming {
            return None;
        }
        if let Some(proc) = slot.proc.as_mut()
            && proc.reusable(&self.key, self.idle, self.limit)
            && !(replace_stale && proc.task_turns > 0)
        {
            return None;
        }
        let recent = if done.is_empty() { String::new() } else { format!(" Earlier tasks, context only: {}.", done.join("; ")) };
        slot.proc = None; // the old process is killed
        let proc = Proc::spawn(&self.exe, &self.model, self.key.clone()).ok()?;
        slot.warming = true;
        Some(WarmJob { proc, slot: self.slot.clone(), recent })
    }
}

impl WarmJob {
    async fn finish(mut self) {
        let ok = self.proc.warm_up(&self.recent).await;
        let mut slot = self.slot.lock().unwrap();
        slot.warming = false;
        if ok && !slot.busy && slot.proc.is_none() {
            slot.proc = Some(self.proc);
        }
    }
}

impl CliBrain {
    pub(super) fn new(model: Option<&str>) -> Result<Self, ModelError> {
        let exe = find_claude().ok_or_else(|| {
            ModelError::Unavailable("Claude Code is not installed (no 'claude' command found).".into())
        })?;
        let mut brain = Self::with_exe(exe, model);
        // 1.5.9: the Haiku fast lane is OFF unless the person sets `fast_lane = true`. Two warm processes (Full + Fast) opened two
        // relay connections at once and CI run 50464821906 got `relay refused: busy` on every K task (K1, K2, K8, K12).
        brain.fast_lane = crate::settings::load().fast_lane == Some(true);
        // Start-up first: the warm process is started just after launch on a background task, never in Jarvis's own
        // start-up path (1.2.0 CI suite G: a spare started inside start-up delayed the pill and a first shortcut press was lost).
        // 1.5.1 (K12/K1 round 50427231407): at 5 s a cold warm-up (5.5 s on the runner) ran until 10.5 s and a task spoken
        // at 2.4 s waited 3.8 s for it; started at 1 s it is ready about when the first sentence ends.
        brain.prewarm_after(std::time::Duration::from_secs(1));
        Ok(brain)
    }

    fn with_exe(exe: PathBuf, model: Option<&str>) -> Self {
        Self {
            exe,
            profile_model: model.map(str::to_owned),
            slot: Arc::default(),
            fast_slot: Arc::default(),
            fast_lane: false,
            lane: Arc::new(StdMutex::new(Lane::Full)),
            idle_reset: IDLE_RESET,
            token_reset: TOKEN_RESET,
        }
    }

    fn slot_of(&self, lane: Lane) -> &Arc<StdMutex<Slot>> {
        match lane {
            Lane::Full => &self.slot,
            Lane::Fast => &self.fast_slot,
        }
    }

    fn lane_model(&self, lane: Lane) -> String {
        match lane {
            Lane::Full => self.model_now(),
            Lane::Fast => FAST_MODEL.to_owned(),
        }
    }

    fn lane_key(&self, lane: Lane) -> String {
        format!("{}\n{}", self.lane_model(lane), crate::settings::load().instructions().unwrap_or_default())
    }

    /// May short commands use the Haiku lane right now? Only when the person is on the default model (Sonnet): a person
    /// who picked another model gets exactly that model for everything. JARVIS_NO_FAST_LANE=1 and the
    /// `fast_lane = false` setting switch it off.
    fn fast_allowed(&self) -> bool {
        self.fast_lane
            && std::env::var("JARVIS_NO_FAST_LANE").map(|v| v.trim() != "1").unwrap_or(true)
            && crate::settings::load().fast_lane()
            && self.model_now() == DEFAULT_MODEL
    }

    fn lanes(&self) -> Vec<Lane> {
        if self.fast_allowed() { vec![Lane::Full, Lane::Fast] } else { vec![Lane::Full] }
    }

    /// Make sure a good warm process is waiting (when listening begins, after a reset, after a task).
    /// Needs a running Tokio runtime; without one (unit tests) the next task starts cold.
    pub(super) fn prewarm(&self) {
        self.prewarm_after(std::time::Duration::ZERO);
    }

    /// 1.5.7 (A3): every lane in use is warmed, in parallel.
    fn prewarm_after(&self, delay: std::time::Duration) {
        for lane in self.lanes() {
            self.prewarm_lane(lane, delay);
        }
    }

    fn prewarm_lane(&self, lane: Lane, delay: std::time::Duration) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        let plan = self.warm_plan(lane);
        if delay.is_zero() {
            // Spawned right here (so a task arriving a moment later waits for it, never starts a second one);
            // only the warm-up turn runs in the background.
            if let Some(job) = plan.begin() {
                rt.spawn(job.finish());
            }
        } else {
            rt.spawn(async move {
                tokio::time::sleep(delay).await;
                if let Some(job) = plan.begin() {
                    job.finish().await;
                }
            });
        }
    }

    fn warm_plan(&self, lane: Lane) -> WarmPlan {
        WarmPlan {
            exe: self.exe.clone(),
            model: self.lane_model(lane),
            key: self.lane_key(lane),
            slot: self.slot_of(lane).clone(),
            tasks_slot: self.slot.clone(),
            idle: self.idle_reset,
            limit: self.token_reset,
        }
    }

    /// After a task: if nothing else happens for the idle period, start the replacement process and warm it
    /// then, rather than at the next task. Once per idle period: the re-warm arms no timer of its own, so
    /// only a new task starts the next countdown (no loop that burns usage). Per lane.
    fn arm_idle(&self, lane: Lane) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        let epoch = {
            let mut slot = self.slot_of(lane).lock().unwrap();
            slot.epoch += 1;
            slot.epoch
        };
        let plan = self.warm_plan(lane);
        rt.spawn(async move {
            tokio::time::sleep(plan.idle).await;
            let quiet = {
                let slot = plan.slot.lock().unwrap();
                slot.epoch == epoch && !slot.busy && !slot.warming
            };
            if quiet && let Some(job) = plan.begin_forced() {
                job.finish().await;
            }
        });
    }

    /// Skydive parity #10: the speed picked in settings.toml wins over the profile; the env var wins over both.
    /// Read at every new task, so a change in the Settings window applies without a restart.
    fn model_now(&self) -> String {
        std::env::var("JARVIS_CLI_MODEL")
            .ok()
            .or_else(|| crate::settings::load().cli_model().map(str::to_owned))
            .or_else(|| self.profile_model.clone())
            .unwrap_or_else(|| DEFAULT_MODEL.to_owned())
    }

    /// The warm process of a lane if it is still good, else a new one. `fresh` says the conversation starts empty.
    /// `mid_task`: only this process has seen the task, so age and size do not replace it.
    async fn lease(&self, lane: Lane, mid_task: bool) -> Result<(Lease, bool), ModelError> {
        let (idle, limit) = if mid_task { (std::time::Duration::MAX, u64::MAX) } else { (self.idle_reset, self.token_reset) };
        let own = self.slot_of(lane).clone();
        // A process still in its warm-up turn (about a second) is waited for, never doubled.
        for _ in 0..500 {
            if !own.lock().unwrap().warming {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let key = self.lane_key(lane);
        let mut slot = own.lock().unwrap();
        let mut warm = slot.proc.take().filter(|_| !slot.busy);
        if let Some(proc) = warm.as_mut()
            && !proc.reusable(&key, idle, limit)
        {
            warm = None; // dropped: the old process is killed, a fresh one takes over
        }
        let was_warm = warm.is_some();
        let proc = match warm {
            Some(proc) => proc,
            None => Proc::spawn(&self.exe, &self.lane_model(lane), key)?,
        };
        slot.busy = true;
        Ok((Lease { slot: own.clone(), tasks_slot: self.slot.clone(), proc: Some(proc) }, !was_warm))
    }

    /// One turn on a lane's warm process. A new task is marked NEW TASK and carries the recent tasks; the
    /// task's later turns (tool results) go through unchanged. Dropping this future (Stop) interrupts the
    /// reply on the next turn but keeps the process and its conversation.
    /// Every call of the reply goes out on `tx` the moment it is complete, in order; the returned Reply holds
    /// the same calls with the same ids.
    #[cfg(test)]
    pub(super) async fn complete(
        &self,
        session: &str,
        generation: u64,
        turn: &[Value],
        tx: tokio::sync::mpsc::UnboundedSender<Call>,
    ) -> Result<Reply, ModelError> {
        let (end, _closed) = tokio::sync::mpsc::unbounded_channel::<()>();
        self.complete_with_end(session, generation, turn, tx, end).await
    }

    /// `complete`, and `end` hears once when no further call can follow in the reply (1.5.7 item 8).
    ///
    /// 1.5.7 (A2): a short one-step command goes to the Haiku lane; a reply from it that errors, holds no action, or
    /// says it cannot do it is asked again once on the Full lane, as long as no action of it went out yet.
    pub(super) async fn complete_with_end(
        &self,
        _session: &str,
        _generation: u64,
        turn: &[Value],
        tx: tokio::sync::mpsc::UnboundedSender<Call>,
        end: tokio::sync::mpsc::UnboundedSender<()>,
    ) -> Result<Reply, ModelError> {
        let words = task_words(turn);
        let lane = match &words {
            Some(words) => {
                let lane = if self.fast_allowed() { classify_lane(words) } else { Lane::Full };
                *self.lane.lock().unwrap() = lane;
                lane
            }
            None => *self.lane.lock().unwrap(),
        };
        if lane == Lane::Full || words.is_none() {
            return self.complete_lane(lane, turn, tx, end, Arc::default()).await;
        }
        let sent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        crate::testhook::log_always("brain_lane", "fast");
        let first = self.complete_lane(Lane::Fast, turn, tx.clone(), end.clone(), sent.clone()).await;
        let went_out = sent.load(Ordering::SeqCst) > 0;
        let retry = !went_out
            && match &first {
                Err(_) => true,
                Ok(reply) => reply.calls.is_empty(),
            };
        if !retry {
            return first;
        }
        crate::testhook::log_always("brain_fast_retry", first.as_ref().map(|r| r.text.clone()).unwrap_or_else(|e| e.to_string()));
        if let Some(words) = &words {
            // The failed fast attempt noted this task; the Full lane notes it again.
            let mut slot = self.slot.lock().unwrap();
            if slot.tasks.back().is_some_and(|t| &t.words == words) {
                slot.tasks.pop_back();
            }
        }
        *self.lane.lock().unwrap() = Lane::Full;
        self.complete_lane(Lane::Full, turn, tx, end, Arc::default()).await
    }

    async fn complete_lane(
        &self,
        lane: Lane,
        turn: &[Value],
        tx: tokio::sync::mpsc::UnboundedSender<Call>,
        end: tokio::sync::mpsc::UnboundedSender<()>,
        sent: Arc<std::sync::atomic::AtomicUsize>,
    ) -> Result<Reply, ModelError> {
        let make_stream = || CallStream::new(tx.clone()).with_end(end.clone()).counted(sent.clone());
        let words = task_words(turn);
        let add_on = words.as_deref().is_some_and(|w| w.starts_with(ADD_ON));
        let (mut lease, fresh) = self.lease(lane, words.is_none() || add_on).await?;
        // No turn of its own yet: just started (or only warmed up), so it has never heard the running task.
        let knows_nothing = lease.proc().task_turns == 0;
        let content = match &words {
            Some(words) => {
                let mut slot = self.slot.lock().unwrap();
                let mut content = new_task_content(turn, words, &slot.tasks, fresh);
                let note = match slot.tasks.back().filter(|_| add_on).cloned() {
                    // An add-on carries the finished task on: same task, same log.
                    Some(mut note) => {
                        content.insert(0, task_recap(&note, knows_nothing));
                        note.log.push(format!("He added: {}", added_words(words)));
                        note.outcome = "(still running)".into();
                        note
                    }
                    None => TaskNote { words: words.clone(), outcome: "(still running)".into(), log: Vec::new() },
                };
                slot.tasks.push_back(note);
                while slot.tasks.len() > RECENT_TASKS + 1 {
                    slot.tasks.pop_front();
                }
                content
            }
            None => {
                let mut content = user_content(turn);
                let mut slot = self.slot.lock().unwrap();
                if let Some(note) = slot.tasks.back_mut() {
                    note.log.extend(turn_log(&content));
                    if knows_nothing {
                        content.insert(0, task_recap(note, true));
                    }
                }
                content
            }
        };
        let mut stream = make_stream();
        let was_warm = lease.proc().used;
        if words.is_some() {
            self.slot_of(lane).lock().unwrap().last_warm = Some(was_warm);
        }
        // 1.5.1 (Suite K11, real Claude): the old reply would not stop in time and the task failed with a
        // transport error, leaving Jarvis paused and deaf to the answer that followed. A process that will not
        // settle (or dies under a new task before any action) is replaced at once by a fresh one that carries
        // the recent tasks, and the task runs on it. Never an error the person has to repeat themselves for.
        let mut content = content;
        let mut settled = lease.proc().settle().await;
        let mut text = None;
        for attempt in 0..2 {
            if !settled {
                crate::testhook::log_always("brain_replaced", if attempt == 0 { "did not settle" } else { "failed before any action" });
                lease.proc = Some(Proc::spawn(&self.exe, &self.lane_model(lane), self.lane_key(lane))?);
                if let Some(words) = &words {
                    let slot = self.slot.lock().unwrap();
                    let earlier: VecDeque<TaskNote> = slot.tasks.iter().take(slot.tasks.len().saturating_sub(1)).cloned().collect();
                    content = new_task_content(turn, words, &earlier, true);
                    if add_on && let Some(note) = slot.tasks.back() {
                        content.insert(0, task_recap(note, true));
                    }
                } else {
                    // A later step of a running task: the new process is told the task and what is already done.
                    content = user_content(turn);
                    if let Some(note) = self.slot.lock().unwrap().tasks.back() {
                        content.insert(0, task_recap(note, true));
                    }
                }
            }
            lease.proc().patience = (attempt == 0).then_some(SILENCE);
            match lease.proc().ask(content.clone(), &mut stream).await {
                Ok(t) => {
                    text = Some(t);
                    break;
                }
                Err(e) if attempt == 0 && stream.sent.is_empty() => {
                    crate::testhook::log_always("brain_retry", e.to_string());
                    stream = make_stream();
                    settled = false;
                }
                Err(e) => {
                    lease.discard();
                    return Err(e);
                }
            }
        }
        let Some(mut text) = text else {
            lease.discard();
            return Err(ModelError::Transport("Claude Code failed twice".into()));
        };
        if stream.interrupted && stream.sent.is_empty() {
            // Off the rails with nothing done (fake XML actions, or a long reply with none): one plain retry.
            stream = make_stream();
            let again = vec![json!({"type":"text","text":RETRY_FORMAT})];
            text = match lease.proc().ask(again, &mut stream).await {
                Ok(text) => text,
                Err(e) => {
                    lease.discard();
                    return Err(e);
                }
            };
        }
        super::memory::apply_reply(&text);
        let reply = stream.finish(parse_reply(&text));
        {
            let mut slot = self.slot.lock().unwrap();
            if let Some(last) = slot.tasks.back_mut() {
                let outcome = if reply.calls.is_empty() { "finished" } else { "in progress" };
                last.outcome = if reply.text.is_empty() { outcome.to_owned() } else { format!("{outcome}, said: {}", reply.text) };
                last.log.extend(reply.calls.values().map(|c| format!("You did: {} {}", c.name, short(&c.arguments, 200))));
            }
        }
        // Never reset in the middle of a task: the next new task's lease replaces a process that grew too big.
        let limit = if reply.calls.is_empty() { self.token_reset } else { u64::MAX };
        if !lease.finish(limit) {
            // Context got big (or the process is gone): the next task's process starts now, while nobody waits.
            self.prewarm_lane(lane, std::time::Duration::ZERO);
        }
        self.arm_idle(lane);
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Skydive parity #13 (real pass + planted fail) and #11.
    #[test]
    fn usage_limits_are_named_with_reset_and_claudes_words() {
        let n = usage_limit_notice("Claude AI usage limit reached|1797584700").unwrap();
        assert!(n.contains("out of usage") && n.contains("Resets") && n.contains("Claude AI usage limit reached"), "{n}");
        let n = usage_limit_notice("You've hit your weekly limit · resets Dec 22, 3am (Australia/Sydney)").unwrap();
        assert!(n.contains("weekly limit") && n.contains("resets Dec 22"), "{n}");
        assert!(usage_limit_notice("Claude Code error: invalid model").is_none());
        assert!(usage_limit_notice("error_during_execution").is_none());
        let n = usage_limit_notice("You've hit your session limit · resets 8pm").unwrap();
        assert!(n.starts_with("Your Claude plan is out of usage for this 5-hour session."), "{n}");
        let n = usage_limit_notice("You've hit your weekly limit · resets Dec 22").unwrap();
        assert!(n.starts_with("Your Claude plan is out of usage for this week."), "{n}");
        let n = usage_limit_notice("You've hit your monthly spend limit").unwrap();
        assert!(n.starts_with("Your Claude plan is out of usage: the monthly spend limit is reached."), "{n}");
        let n = usage_limit_notice("API Error: Server is temporarily limiting requests (not your usage limit) · Rate limited").unwrap();
        assert!(n.contains("servers are busy") && !n.contains("out of usage"), "{n}");
        let n = usage_limit_notice("API Error: 429 rate limit exceeded").unwrap();
        assert!(n.contains("limiting requests") && !n.contains("out of usage"), "{n}");
    }

    #[test]
    fn clock_text_is_a_real_calendar_date() {
        assert_eq!(utc_text(0), "Thu 1 Jan 1970, 00:00");
        assert_eq!(utc_text(1797584700), "Fri 18 Dec 2026, 09:05");
        assert_eq!(utc_text(951782400), "Tue 29 Feb 2000, 00:00");
        assert!(!local_now().is_empty());
    }

    #[test]
    fn standing_instructions_ride_with_every_task() {
        let p = with_instructions(system_prompt(), Some("Reply in British English.".into()));
        assert!(p.ends_with("Reply in British English.\n") && p.contains("standing instructions"));
        assert_eq!(with_instructions("x".into(), None), "x");
    }

    #[test]
    fn the_system_prompt_covers_steering_help_and_window_switching() {
        let p = system_prompt();
        assert!(p.contains("SAME task") && p.contains("own help (F1") && p.contains("focus_window") && p.contains("local date and time"));
        assert!(p.contains("must show the task done") && p.contains("Not a task, ignored"));
    }

    // ---- Jarvis 1.5.7 A2: which lane ----------------------------------------------------------------------------

    #[test]
    fn short_one_step_commands_go_fast_and_everything_else_stays_on_the_full_lane() {
        for words in [
            "open YouTube", "Open Chrome.", "hey jarvis open notepad", "close the tab", "switch to Chrome", "scroll down",
            "volume up", "mute", "go back", "new tab", "turn the volume down", "Open the calculator please", "go to youtube.com",
            "next tab", "minimize the window", "show desktop", "refresh the page", "page down",
        ] {
            assert_eq!(classify_lane(words), Lane::Fast, "{words}");
        }
        for words in [
            // multi-step and add-ons
            "open YouTube and search for cats", "open youtube then play mrbeast", "open both tabs", "close all windows",
            "scroll down and then click the first video", "open every tab", "open Chrome, then Discord",
            "While you were working the user added (apply it to THIS task): scroll down",
            // questions and conversation
            "what's the weather", "can you open YouTube", "do you understand the task?", "open youtube?", "how do I close this",
            // context, steering, drawing, typing, messaging
            "open it again", "close that", "actually don't do that", "undo that", "stop", "draw a rocket", "animate a house",
            "message Alan on Discord", "type hello", "search for cats", "play some music", "click the blue button",
            // unknown verbs, empty, too long
            "", "   ", "hello there", "make me a sandwich", "open the recipe for the very best chocolate cake in the whole world",
            // verbs that need a second word
            "go crazy", "turn it up", "new idea", "show me", "press and hold the key",
        ] {
            assert_eq!(classify_lane(words), Lane::Full, "{words:?}");
        }
    }

    #[test]
    fn the_calls_array_closing_is_told_as_soon_as_it_closes() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<Call>();
        let (end_tx, mut end_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let mut stream = CallStream::new(tx).with_end(end_tx);
        let text = r#"{"calls":[{"name":"key","args":{"chord":["Ctrl","L"]}},{"name":"text","args":{"text":"a]b"}}],"say":"Opening it now, one moment."}"#;
        let close = text.find("}],").unwrap() + 2;
        stream.feed(&text[..close - 1]);
        assert!(end_rx.try_recv().is_err(), "still open: a ] inside typed text does not count");
        stream.feed(&text[close - 1..close + 1]);
        assert!(end_rx.try_recv().is_ok(), "told when the array closes, before the say words");
        stream.feed(&text[close + 1..]);
        assert!(end_rx.try_recv().is_err(), "told once");
        let reply = stream.finish(parse_reply(text));
        assert_eq!(reply.calls.len(), 2);
        assert!(end_rx.try_recv().is_err(), "finish does not tell again");
        // A reply read only at the end (nothing streamed) is told at the end.
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<Call>();
        let (end_tx, mut end_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let stream = CallStream::new(tx).with_end(end_tx);
        stream.finish(parse_reply(r#"{"calls":[{"name":"wait","args":{"ms":1}}]}"#));
        assert!(end_rx.try_recv().is_ok());
    }

    #[test]
    fn the_prompt_asks_for_one_reply_with_several_steps_and_shortcuts_first() {
        let p = system_prompt();
        assert!(p.contains("PLAN THE WHOLE STRETCH, THEN LOOK ONCE") && p.contains("NO screenshot between steps"), "batching rule");
        assert!(p.contains("stops the rest") && p.contains("end the reply too"), "failure and window-change rule");
        assert!(p.contains("SHORTCUTS FIRST, VISION LAST") && p.contains("Ctrl+L") && p.contains("Alt+Tab") && p.contains("PageDown"), "shortcut table");
        assert!(p.contains("A reply holds at most 8"));
    }

    #[test]
    fn a_drawing_turn_carries_every_earlier_ask_and_a_change_only_what_is_named_rule() {
        // FOUNDER-RULE Joel 24 Dec 2026: "If I say 'ultra realistic' it needs to be ultra realistic"; "it would change things I didn't ask it to change".
        let mut recent = VecDeque::new();
        for w in ["draw a transformer going from car to robot", "make it ultra realistic like the movie", "the pieces don't float, they connect"] {
            recent.push_back(TaskNote { words: w.into(), outcome: "done".into(), log: vec![] });
        }
        let h = drawing_asks(&recent);
        assert!(h.contains("ultra realistic like the movie") && h.contains("don't float"), "earlier asks carried in full");
        assert!(h.contains("CHANGE ONLY WHAT HIS NEW WORDS NAME") && h.contains("change nothing"), "scope lock + ask when unclear");
        let h2 = drawing_asks(&VecDeque::new());
        assert!(h2.contains("CHANGE ONLY WHAT HIS NEW WORDS NAME"));
    }

    #[test]
    fn the_prompt_sets_the_quality_scope_and_rig_rules() {
        let p = system_prompt();
        assert!(p.contains("QUALITY WORDS ARE THE STANDARD"), "quality words contract");
        assert!(p.contains("say so in the FIRST reply"), "honest about what vector drawing can reach");
        assert!(p.contains("JOINED PARTS"), "rigs: attach + hinge");
        assert!(p.contains("never let parts float"), "connected motion, not floating");
        assert!(p.contains("NEVER ACT ON WORDS YOU DID NOT CATCH"), "unclear words: ask, change nothing");
        assert!(p.contains("means stop and ask what is wrong"), "no = stop, never redraw");
    }

    #[test]
    fn the_prompt_sets_the_collaborator_voice_default() {
        // FOUNDER-RULE Joel 23 Dec 2026: talk like a human beside me — start + each real step
        // + verdicts/questions, never every micro-action.
        let p = system_prompt();
        assert!(p.contains("TALK LIKE A PERSON BESIDE THEM"), "collaborator voice contract present");
        assert!(p.contains("never empty"), "say is never empty (was going too quiet)");
        assert!(p.contains("On the FIRST reply") && p.contains("On EACH later reply"), "start + each real step");
        assert!(p.contains("VERDICT in human words"), "gives a verdict, not a screen read-out");
        assert!(p.contains("stuck or unsure"), "speaks up when stuck/unsure");
        assert!(p.contains("never narrate every click"), "no micro-action narration");
    }

    #[test]
    fn the_prompt_keeps_look_ups_quick() {
        // Joel 23 Dec 2026: a Bondi beach question took 40 s and more, page after page.
        assert!(system_prompt().contains("A LOOK-UP IS QUICK"));
    }

    #[test]
    fn a_json_reply_becomes_calls_in_order() {
        let r = parse_reply("```json\n{\"say\":\"ok\",\"calls\":[{\"name\":\"click\",\"args\":{\"target\":{\"point\":{\"x\":0.5,\"y\":0.5}}}},{\"name\":\"key\",\"args\":{\"chord\":[\"Ctrl\",\"S\"]}}]}\n```");
        assert_eq!(r.text, "ok");
        let names: Vec<_> = r.calls.values().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["click", "key"]);
        assert!(r.calls[&0].args().is_ok());
        assert_ne!(r.calls[&0].id, r.calls[&1].id);
    }

    #[test]
    fn calls_past_the_cap_are_cut_and_the_task_ends_with_plain_words() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut stream = CallStream::new(tx);
        let calls: Vec<String> = (0..30).map(|_| r#"{"name":"wait","args":{"ms":100}}"#.to_string()).collect();
        stream.feed(&format!(r#"{{"calls":[{}],"say":"animating"}}"#, calls.join(",")));
        assert!(stream.runaway(), "past the cap the reply is a runaway");
        assert_eq!(stream.sent.len(), MAX_CALLS);
    }

    #[test]
    fn a_rejected_thinking_body_is_recognised_and_other_errors_are_not() {
        assert!(thinking_body_rejected("API Error: 400 To turn thinking off on this model, send \"thinking\": {\"type\": \"between_tools\"} instead"));
        assert!(thinking_body_rejected("API Error: 400 thinking.type: Input tag 'between_tools' found using 'type' does not match any of the expected tags"));
        assert!(!thinking_body_rejected("API Error: 529 Overloaded"));
        assert!(!thinking_body_rejected("You've hit your usage limit"));
        assert_eq!(THINKING_OFF_BODY, r#"{"thinking":{"type":"between_tools"}}"#);
        // 1.6.45: the 5.6 rejection is recognised too, and 5.6 is sent the form it accepts from the start.
        assert!(thinking_body_rejected("API Error: 400 \"thinking.type.between_tools\" is not supported for this model."));
        assert_eq!(thinking_body("sonnet"), THINKING_LOW_BODY);
        assert_eq!(thinking_body("opus"), THINKING_LOW_BODY);
        assert_eq!(thinking_body("haiku"), THINKING_OFF_BODY);
    }

    #[test]
    fn the_parameter_form_after_thinking_is_read_as_actions() {
        let r = parse_reply(r#"<parameter name="calls">[{"name":"key","args":{"chord":["End"]}},{"name":"wait","args":{"ms":400}}]</parameter> <parameter name="say">Scrolling this tab down first</parameter>"#);
        let names: Vec<_> = r.calls.values().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["key", "wait"]);
        assert_eq!(r.text, "Scrolling this tab down first");
        // cut off before the say part: still the actions
        let r = parse_reply(r#"<parameter name="calls">[{"name":"key","args":{"chord":["End"]}}]"#);
        assert_eq!(r.calls.len(), 1);
        // planted: plain words stay plain words
        assert!(parse_reply("I could not find the button.").calls.is_empty());
    }

    #[test]
    fn an_empty_invoke_before_the_json_is_skipped_not_junk() {
        // Real: Suite K run 50431741318 K3 (4 times in one run).
        let raw = r#"<invoke name="x"> </invoke> {"calls":[{"name":"key","args":{"chord":["Ctrl","L"]}},{"name":"text","args":{"text":"youtube.com"}}],"say":"Opening YouTube."}"#;
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<Call>();
        let mut stream = CallStream::new(tx);
        for chunk in [&raw[..10], &raw[10..30], &raw[30..]] {
            stream.feed(chunk);
            assert!(!stream.runaway(), "an empty invoke is not junk");
        }
        let r = stream.finish(parse_reply(raw));
        let names: Vec<_> = r.calls.values().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["key", "text"]);
        assert_eq!(r.text, "Opening YouTube.");
        // Planted: a real XML action still runs, and a fake one with parameters is still junk.
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<Call>();
        let mut stream = CallStream::new(tx);
        stream.feed("<invoke name=\"x\"><parameter name=\"a\">1</parameter></invoke>");
        assert!(stream.runaway());
        // Planted: the looping empty block (twice) is still junk.
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<Call>();
        let mut stream = CallStream::new(tx);
        stream.feed("<invoke name=\"x\"> </invoke>\n<invoke name=\"x\"> </invoke>");
        assert!(stream.runaway());
    }

    #[test]
    fn the_parameter_form_with_a_stray_closing_invoke_is_read_as_actions() {
        // Real: Suite K run 50430265032 K8, the second tab never scrolled because this came back as words.
        let raw = r#"<parameter name="calls">[{"name":"key","args":{"chord":["Ctrl","A"]}},{"name":"text","args":{"text":"Ingredients"}},{"name":"key","args":{"chord":["Enter"]}},{"name":"wait","args":{"ms":500}}]</parameter> <parameter name="say">Searching for the recipe on this tab.</parameter> </invoke>"#;
        let r = parse_reply(raw);
        let names: Vec<_> = r.calls.values().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["key", "text", "key", "wait"]);
        assert_eq!(r.text, "Searching for the recipe on this tab.");
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<Call>();
        let mut stream = CallStream::new(tx);
        stream.feed(raw);
        let r = stream.finish(parse_reply(raw));
        assert_eq!(r.calls.len(), 4, "streamed then finished: {:?}", r.text);
    }

    #[test]
    fn plain_words_end_the_task() {
        let r = parse_reply("I could not find the button.");
        assert!(r.calls.is_empty());
        assert_eq!(r.text, "I could not find the button.");
        let r = parse_reply("{\"say\":\"done\",\"calls\":[]}");
        assert!(r.calls.is_empty() && r.text == "done");
    }

    #[test]
    fn tool_results_and_images_are_flattened_for_claude_code() {
        let turn = vec![json!({"role":"user","content":[
            {"type":"tool_result","tool_use_id":"cli-1","content":"{\"status\":\"executed\"}"},
            {"type":"image","source":{"type":"base64","media_type":"image/jpeg","data":"AAAA"}}]})];
        let c = user_content(&turn);
        assert_eq!(c[0]["type"], "text");
        assert!(c[0]["text"].as_str().unwrap().contains("executed"));
        assert_eq!(c[1]["type"], "image");
    }

    // Jarvis 1.4.0: actions run as soon as Claude has written them.
    #[test]
    fn each_call_is_found_the_moment_its_object_closes() {
        let reply = "```json\n{\"calls\": [{\"name\": \"open_url\", \"args\": {\"url\": \"instagram.com/mrbeast\"}}, {\"name\": \"type_text\", \"args\": {\"text\": \"a } and a { and a \\\" quote ]\"}}], \"say\": \"Opening it.\"}\n```";
        let mut scanner = CallScanner::default();
        let mut found = Vec::new();
        let mut first_at = None;
        for (i, ch) in reply.char_indices() {
            let got = scanner.feed(&ch.to_string());
            if !got.is_empty() && first_at.is_none() {
                first_at = Some(i);
            }
            found.extend(got);
        }
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].contains("open_url") && found[1].contains("a } and a {"));
        // The first call is out before the second one starts, long before the say line.
        assert!(first_at.unwrap() < reply.find("type_text").unwrap());
    }

    #[test]
    fn planted_objects_outside_calls_never_count() {
        let mut scanner = CallScanner::default();
        let found = scanner.feed("I'll do {this}. {\"say\": \"x {\\\"calls\\\": [{}]}\", \"other\": [{\"name\": \"click\"}], \"calls\": []}");
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn streamed_calls_keep_their_ids_and_the_rest_follow_in_order() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut stream = CallStream::new(tx);
        let text = "{\"calls\": [{\"name\": \"key\", \"args\": {\"chord\": [\"Ctrl\", \"L\"]}}, {\"name\": \"type_text\", \"args\": {\"text\": \"hi\"}}], \"say\": \"ok\"}";
        stream.feed(&text[..60]);
        let first = rx.try_recv().expect("first call out while streaming");
        assert_eq!(first.name, "key");
        stream.feed(&text[60..]);
        let reply = stream.finish(parse_reply(text));
        let second = rx.try_recv().unwrap();
        assert!(rx.try_recv().is_err());
        let ids: Vec<_> = reply.calls.values().map(|c| c.id.clone()).collect();
        assert_eq!(ids, [first.id, second.id]);
        assert_eq!(reply.text, "ok");
    }

    #[test]
    fn calls_the_stream_missed_come_from_the_final_reply() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let stream = CallStream::new(tx);
        let reply = stream.finish(parse_reply("{\"say\":\"ok\",\"calls\":[{\"name\":\"scroll\",\"args\":{}}]}"));
        assert_eq!(rx.try_recv().unwrap().id, reply.calls[&0].id);
    }

    #[test]
    fn xml_style_calls_are_read_not_dropped() {
        let r = parse_reply("Typing it.\n<invoke name=\"key\">\n<parameter name=\"chord\">[\"ctrl\",\"l\"]</parameter>\n</invoke>\n<invoke name=\"type_text\">\n<parameter name=\"text\">instagram.com/mrbeast</parameter>\n</invoke>");
        let names: Vec<_> = r.calls.values().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["key", "type_text"]);
        assert_eq!(r.calls[&0].args().unwrap()["chord"][1], "l");
        assert_eq!(r.calls[&1].args().unwrap()["text"], "instagram.com/mrbeast");
        assert_eq!(r.text, "Typing it.");
    }

    #[test]
    fn short_form_native_actions_are_real_tools() {
        for (name, args) in [("open_url", json!({"target":"instagram.com/mrbeast"})), ("open_url", json!({"url":"youtube.com"})), ("launch_app", json!({"target":"Notepad"}))] {
            match tools::update(name, args).unwrap() {
                crate::control::Update::SemanticAction { intent, target, .. } => assert!(intent == name && !target.is_empty()),
                other => panic!("{other:?}"),
            }
        }
        // planted: a short form with nothing to act on is refused, never run blank
        assert!(tools::update("open_url", json!({})).is_err());
        assert!(tools::update("open_anything", json!({"target":"x"})).is_err());
    }

    // Jarvis 1.4.0: XML-style actions run as they arrive; a fake one or a long reply with no action stops it.
    #[test]
    fn xml_actions_stream_and_fake_ones_mark_a_runaway() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut stream = CallStream::new(tx);
        stream.feed("\n<invoke name=\"semantic_action\">\n<parameter name=\"intent\">open_url</parameter>\n<parameter name=\"target\">instagram.com/mrbeast</parameter>\n<parameter name=\"expected_effect\">page</parameter>\n</inv");
        assert!(rx.try_recv().is_err(), "not before </invoke>");
        stream.feed("oke>\n");
        assert_eq!(rx.try_recv().unwrap().name, "semantic_action");
        assert!(!stream.runaway());
        // planted: the 26-67 s loop seen on 18 Dec
        stream.feed("<invoke name=\"x\">\n</invoke>\n");
        assert!(stream.runaway());
        assert!(rx.try_recv().is_err(), "a fake action is never run");
        stream.interrupted = true;
        let reply = stream.finish(parse_reply("<invoke name=\"x\">\n</invoke>"));
        assert_eq!(reply.calls.len(), 1);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_long_reply_with_no_action_is_a_runaway_and_a_normal_one_is_not() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut stream = CallStream::new(tx);
        stream.feed(&"I am thinking about this. ".repeat(80));
        assert!(stream.runaway());
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut stream = CallStream::new(tx);
        stream.feed("{\"calls\": [{\"name\": \"open_url\", \"args\": {\"target\": \"youtube.com\"}}], \"say\": \"Opening YouTube.\"}");
        assert!(!stream.runaway());
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut stream = CallStream::new(tx);
        stream.interrupted = true;
        assert!(stream.finish(Reply::default()).text.starts_with("Couldn't do it"));
    }

    #[test]
    fn the_prompt_asks_for_calls_first() {
        let p = system_prompt();
        assert!(p.find("{\"calls\"").unwrap() < p.find("\"say\": \"one short").unwrap());
    }

    #[test]
    fn the_system_prompt_lists_every_tool() {
        let p = system_prompt();
        for tool in tools::declarations() {
            assert!(p.contains(tool["name"].as_str().unwrap()));
        }
    }
}

#[cfg(test)]
mod dump {
    /// `JARVIS_DUMP_PROMPT=<file> cargo test --lib dump_system_prompt -- --ignored`: the exact prompt, for
    /// measuring Claude's replies to it outside Jarvis.
    #[test]
    #[ignore]
    fn dump_system_prompt() {
        if let Ok(path) = std::env::var("JARVIS_DUMP_PROMPT") {
            std::fs::write(path, super::system_prompt()).unwrap();
        }
    }
}

#[cfg(all(test, unix))]
mod warm_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A fake `claude -p` that speaks stream-json, logs every start and turn, answers an interrupt, and
    /// holds a reply open when the words say SLOW. Each test gets its own script and log.
    fn stub(tag: &str, tokens: u64) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("jarvis-warm-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("stub.log");
        let script = format!(
            r#"#!/usr/bin/env python3
import sys, json, os, threading, queue, time
log = open({log:?}, "a")
model = sys.argv[sys.argv.index("--model") + 1] if "--model" in sys.argv else "?"
log.write("START %d cwd=%s model=%s\n" % (os.getpid(), os.getcwd(), model)); log.flush()
log.write("MEANS %s %s\n" % (os.environ.get("ANTHROPIC_DEFAULT_SONNET_MODEL"), os.environ.get("ANTHROPIC_DEFAULT_OPUS_MODEL"))); log.flush()
q = queue.Queue()
def reader():
    for line in sys.stdin:
        q.put(line)
    q.put(None)
threading.Thread(target=reader, daemon=True).start()
def out(o):
    sys.stdout.write(json.dumps(o) + "\n"); sys.stdout.flush()
def interrupted():
    log.write("INTERRUPT\n"); log.flush()
    out({{"type": "result", "subtype": "error_during_execution", "is_error": True, "result": "interrupted"}})
n = 0
while True:
    line = q.get()
    if line is None:
        break
    msg = json.loads(line)
    if msg["type"] == "control_request":
        interrupted(); continue
    note = " ".join(p.get("text", "") for p in msg["message"]["content"] if p.get("type") == "text")
    if "Warm-up only" in note:
        time.sleep(0.5)
    n += 1
    log.write("TURN %d %s\n" % (os.getpid(), note.replace("\n", " | "))); log.flush()
    if "DIEONCE" in note and "DIED" not in open({log:?}).read():
        log.write("DIED\n"); log.flush(); os._exit(1)
    if "MUTEONCE" in note and "MUTED" not in open({log:?}).read():
        log.write("MUTED\n"); log.flush(); continue
    if "SLOW" in note.split("): ")[-1]:
        out({{"type": "stream_event", "event": {{"type": "message_start"}}}})
        q.get(timeout=20)
        interrupted(); continue
    text = json.dumps({{"calls": [], "say": "done %d" % n}})
    if "CALLME" in note:
        text = json.dumps({{"calls": [{{"name": "wait", "args": {{"ms": 1}}}}], "say": "did %d on %s" % (n, model)}})
    out({{"type": "stream_event", "event": {{"type": "message_start"}}}})
    out({{"type": "stream_event", "event": {{"type": "content_block_delta", "index": 0, "delta": {{"type": "text_delta", "text": text}}}}}})
    out({{"type": "result", "subtype": "success", "is_error": False, "result": text, "usage": {{"input_tokens": 10 if "Warm-up only" in note else {tokens}}}}})
"#,
            log = log.display().to_string()
        );
        let exe = dir.join("claude");
        std::fs::write(&exe, script).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        (exe, log)
    }

    fn task(words: &str) -> Vec<Value> {
        vec![json!({"role":"user","content":[{"type":"text","text":words}]})]
    }

    async fn run(brain: &CliBrain, words: &str) -> Reply {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<Call>();
        brain.complete("s", 1, &task(words), tx).await.unwrap()
    }

    fn lines(log: &Path, prefix: &str) -> Vec<String> {
        std::fs::read_to_string(log).unwrap_or_default().lines().filter(|l| l.starts_with(prefix)).map(str::to_owned).collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn two_tasks_reuse_one_process_and_the_second_is_marked_new() {
        let (exe, log) = stub("reuse", 10);
        let brain = CliBrain::with_exe(exe, Some("sonnet"));
        assert_eq!(run(&brain, "scroll to the recipe on both tabs").await.text, "done 1");
        assert_eq!(run(&brain, "do you understand the task?").await.text, "done 2");
        assert_eq!(lines(&log, "START").len(), 1, "one child for both tasks");
        let turns = lines(&log, "TURN");
        assert_eq!(turns.len(), 2);
        assert!(turns[0].contains("NEW TASK") && !turns[0].contains("Recent tasks"), "{}", turns[0]);
        assert!(turns[1].contains("NEW TASK (earlier tasks in this conversation are context"), "{}", turns[1]);
        assert!(turns[1].contains("Recent tasks") && turns[1].contains("scroll to the recipe on both tabs"), "{}", turns[1]);
        assert!(turns[1].contains("finished, said: done 1") && turns[1].contains("do you understand the task?"), "{}", turns[1]);
        assert!(lines(&log, "START")[0].contains("jarvis-brain-test"), "runs in its own small folder");
        assert!(brain_dir().join("CLAUDE.md").is_file());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_silent_claude_is_replaced_and_the_task_still_runs() {
        let (exe, log) = stub("mute", 10);
        let brain = CliBrain::with_exe(exe, Some("sonnet"));
        run(&brain, "first job").await;
        let began = std::time::Instant::now();
        assert_eq!(run(&brain, "MUTEONCE write to Alan").await.text, "done 1", "answered by a fresh process");
        assert!(began.elapsed() < SILENCE * 4, "{:?}", began.elapsed());
        assert_eq!(lines(&log, "START").len(), 2);
        let turns = lines(&log, "TURN");
        assert!(turns.last().unwrap().contains("MUTEONCE write to Alan") && turns.last().unwrap().contains("first job"), "the task and what came before: {turns:?}");
        assert_eq!(brain.slot.lock().unwrap().tasks.len(), 2, "the task is noted once");
        // A reply that has begun is never cut off for being slow.
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<Call>();
        let slow = task("SLOW job");
        let kept = tokio::time::timeout(SILENCE + std::time::Duration::from_secs(1), brain.complete("s", 1, &slow, tx)).await;
        assert!(kept.is_err(), "still the same turn after the limit");
        assert_eq!(lines(&log, "START").len(), 2);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn later_turns_of_one_task_are_not_marked_new() {
        let (exe, log) = stub("tool", 10);
        let brain = CliBrain::with_exe(exe, Some("sonnet"));
        run(&brain, "open the page").await;
        let result = vec![json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"a","content":"ok"}]})];
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<Call>();
        brain.complete("s", 1, &result, tx).await.unwrap();
        let turns = lines(&log, "TURN");
        assert!(turns[1].contains("Result of your action") && !turns[1].contains("NEW TASK"), "{}", turns[1]);
        assert_eq!(lines(&log, "START").len(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stop_keeps_the_process_and_the_next_task_interrupts_the_old_reply() {
        let (exe, log) = stub("cancel", 10);
        let brain = CliBrain::with_exe(exe, Some("sonnet"));
        run(&brain, "first job").await;
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<Call>();
        let slow = task("SLOW second job");
        let cancelled = tokio::time::timeout(std::time::Duration::from_millis(500), brain.complete("s", 1, &slow, tx)).await;
        assert!(cancelled.is_err(), "the slow turn was cut off like a Stop");
        assert!(brain.slot.lock().unwrap().proc.is_some(), "Stop hands the process back, it is not killed");
        assert_eq!(run(&brain, "third job").await.text, "done 3");
        assert_eq!(lines(&log, "START").len(), 1, "still the one child");
        assert_eq!(lines(&log, "INTERRUPT").len(), 1);
        let turns = lines(&log, "TURN");
        assert!(turns[2].contains("stopped by the person") && turns[2].contains("SLOW second job"), "{}", turns[2]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn prewarm_sends_one_warmup_turn_that_is_not_a_task_and_the_first_task_is_warm() {
        let (exe, log) = stub("prewarm", 10);
        let brain = CliBrain::with_exe(exe, Some("sonnet"));
        brain.prewarm();
        brain.prewarm(); // a second call never doubles it
        for _ in 0..200 {
            if brain.slot.lock().unwrap().proc.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert_eq!(lines(&log, "START").len(), 1);
        assert_eq!(lines(&log, "TURN").len(), 1);
        assert!(lines(&log, "TURN")[0].contains("Warm-up only"));
        assert_eq!(run(&brain, "first task").await.text, "done 2");
        assert_eq!(lines(&log, "START").len(), 1, "the warm process took the task");
        assert_eq!(brain.slot.lock().unwrap().last_warm, Some(true), "brain_warm=true");
        let turns = lines(&log, "TURN");
        assert_eq!(turns.len(), 2);
        assert!(turns[1].contains("NEW TASK") && !turns[1].contains("Recent tasks") && !turns[1].contains("Warm-up"), "{}", turns[1]);
        assert_eq!(brain.slot.lock().unwrap().tasks.len(), 1, "the warm-up is not in the task history");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_task_that_arrives_during_the_warmup_waits_for_it() {
        let (exe, log) = stub("during", 10);
        let brain = CliBrain::with_exe(exe, Some("sonnet"));
        brain.prewarm();
        run(&brain, "quick task").await; // arrives while the 0.5 s warm-up is in flight
        assert_eq!(lines(&log, "START").len(), 1, "no second process");
        assert_eq!(brain.slot.lock().unwrap().last_warm, Some(true));
        assert_eq!(lines(&log, "TURN").len(), 2);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_quiet_spell_re_warms_once_in_the_background_with_the_recent_tasks() {
        let (exe, log) = stub("idle", 10);
        let mut brain = CliBrain::with_exe(exe, Some("sonnet"));
        brain.idle_reset = std::time::Duration::from_millis(300);
        run(&brain, "task one").await;
        // Wait for the replacement itself (up to 20 s), not a fixed time: a busy machine starts it later.
        for _ in 0..800 {
            if lines(&log, "TURN").len() >= 2 && brain.slot.lock().unwrap().proc.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert_eq!(lines(&log, "START").len(), 2, "the replacement started by itself");
        let turns = lines(&log, "TURN");
        assert_eq!(turns.len(), 2);
        assert!(turns[1].contains("Warm-up only") && turns[1].contains("task one"), "{}", turns[1]);
        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        assert_eq!(lines(&log, "START").len(), 2, "one re-warm per idle period, no loop");
        assert_eq!(lines(&log, "TURN").len(), 2);
        run(&brain, "task two").await;
        assert_eq!(lines(&log, "START").len(), 2, "the task found the warm replacement");
        assert_eq!(brain.slot.lock().unwrap().last_warm, Some(true));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_big_context_starts_a_new_process() {
        let (exe, log) = stub("big", 200_000);
        let brain = CliBrain::with_exe(exe, Some("sonnet"));
        run(&brain, "task one").await;
        assert!(brain.slot.lock().unwrap().proc.is_none(), "past the limit the process is let go");
        run(&brain, "task two").await;
        assert_eq!(lines(&log, "START").len(), 2);
        let (exe, log) = stub("small", 100_000);
        let brain = CliBrain::with_exe(exe, Some("sonnet"));
        run(&brain, "task one").await;
        run(&brain, "task two").await;
        assert_eq!(lines(&log, "START").len(), 1, "under the limit it is kept");
    }

    #[test]
    fn a_replacement_is_told_the_task_what_is_done_and_the_add_ons() {
        let content = vec![
            json!({"type":"text","text":"Result of your action: opened"}),
            json!({"type":"text","text":format!("{ADD_ON} (apply it) then say what you did: scroll down")}),
            json!({"type":"text","text":"Window in front now: Notes"}),
        ];
        let log = turn_log(&content);
        assert_eq!(log, ["Result of your action: opened", "He added: scroll down"]);
        let note = TaskNote { words: "open the notes".into(), outcome: String::new(), log };
        let told = task_recap(&note, true)["text"].as_str().unwrap().to_owned();
        assert!(told.contains("open the notes") && told.contains("He added: scroll down") && told.contains("do NOT do any of them again"), "{told}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_big_context_is_not_reset_in_the_middle_of_a_task() {
        let (exe, log) = stub("bigmid", 200_000);
        let brain = CliBrain::with_exe(exe, Some("sonnet"));
        run(&brain, "CALLME task one").await;
        assert!(brain.slot.lock().unwrap().proc.is_some(), "actions are out: the process is kept");
        let result = vec![json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"a","content":"ok"}]})];
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<Call>();
        brain.complete("s", 1, &result, tx).await.unwrap();
        let turns = lines(&log, "TURN");
        assert_eq!(turns[0].split(' ').nth(1), turns[1].split(' ').nth(1), "the same process took the second step");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_process_that_dies_mid_task_is_replaced_and_told_the_task() {
        let (exe, log) = stub("diemid", 10);
        let brain = CliBrain::with_exe(exe, Some("sonnet"));
        run(&brain, "CALLME open the notes").await;
        let result = vec![json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"a","content":"DIEONCE"}]})];
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<Call>();
        brain.complete("s", 1, &result, tx).await.unwrap();
        let turns = lines(&log, "TURN");
        let last = turns.last().unwrap();
        assert!(last.contains("open the notes") && last.contains("You did: wait") && last.contains("do NOT do any of them again"), "{last}");
    }

    // ---- Jarvis 1.5.7 A2/A3: the two lanes ------------------------------------------------------------------

    fn lane_brain(tag: &str) -> (CliBrain, PathBuf) {
        let (exe, log) = stub(tag, 10);
        let mut brain = CliBrain::with_exe(exe, Some("sonnet"));
        brain.fast_lane = true;
        (brain, log)
    }

    async fn run_with_calls(brain: &CliBrain, words: &str) -> (Reply, usize) {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Call>();
        let reply = brain.complete("s", 1, &task(words), tx).await.unwrap();
        let mut n = 0;
        while rx.try_recv().is_ok() {
            n += 1;
        }
        (reply, n)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_one_step_command_rides_the_haiku_process_and_a_multi_step_one_rides_sonnet() {
        let (brain, log) = lane_brain("lanes");
        let (reply, sent) = run_with_calls(&brain, "open CALLME youtube").await;
        assert_eq!((reply.text.as_str(), sent), ("did 1 on haiku", 1), "short one-step command: fast lane");
        let (reply, _) = run_with_calls(&brain, "open youtube and then CALLME play it").await;
        assert_eq!(reply.text, "did 1 on sonnet", "multi-step: full lane");
        let starts = lines(&log, "START");
        assert_eq!(starts.len(), 2, "one child per lane: {starts:?}");
        assert!(starts.iter().any(|l| l.contains("model=haiku")) && starts.iter().any(|l| l.contains("model=sonnet")), "{starts:?}");
        // The task list is shared: the sonnet lane was told about the haiku lane's task.
        let turns = lines(&log, "TURN");
        assert!(turns.last().unwrap().contains("open CALLME youtube"), "{}", turns.last().unwrap());
        // Later turns of a task stay on the lane the task began on.
        let result = vec![json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"a","content":"ok"}]})];
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<Call>();
        brain.complete("s", 1, &result, tx).await.unwrap();
        assert_eq!(lines(&log, "START").len(), 2, "no third process");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_fast_reply_with_no_action_is_asked_again_once_on_sonnet() {
        let (brain, log) = lane_brain("retry");
        // The stub answers "calls: []" unless the words say CALLME: the fast lane has "nothing to do", so sonnet is asked.
        let reply = run(&brain, "close the tab").await;
        assert_eq!(reply.text, "done 1");
        let starts = lines(&log, "START");
        assert_eq!(starts.len(), 2, "{starts:?}");
        let turns = lines(&log, "TURN");
        assert_eq!(turns.len(), 2, "{turns:?}");
        assert!(turns[1].contains("NEW TASK") && !turns[1].contains("Recent tasks"), "the retry is the same new task, not a repeat: {}", turns[1]);
        assert_eq!(brain.slot.lock().unwrap().tasks.len(), 1, "the task is noted once");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_fast_lane_can_be_switched_off_and_a_chosen_model_is_respected() {
        let (mut brain, log) = lane_brain("off");
        brain.fast_lane = false;
        run(&brain, "scroll down").await;
        assert!(lines(&log, "START").iter().all(|l| l.contains("model=sonnet")));
        // The person chose Opus: everything runs on it, no haiku.
        let (exe, log2) = stub("opus", 10);
        let mut opus = CliBrain::with_exe(exe, Some("opus"));
        opus.fast_lane = true;
        assert!(!opus.fast_allowed());
        run(&opus, "scroll down").await;
        assert!(lines(&log2, "START").iter().all(|l| l.contains("model=opus")));
        // 1.6.45: Claude Code is told which model each short name means.
        let means = lines(&log2, "MEANS");
        assert!(!means.is_empty() && means.iter().all(|l| l.contains("claude-sonnet-5-6 claude-opus-5-6")), "{means:?}");
        assert_eq!(lanes_for(&brain), 1);
    }

    fn lanes_for(brain: &CliBrain) -> usize {
        brain.lanes().len()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn both_lanes_are_warmed_in_parallel_at_start_up() {
        let (brain, log) = lane_brain("both");
        brain.prewarm();
        for _ in 0..200 {
            if brain.slot.lock().unwrap().proc.is_some() && brain.fast_slot.lock().unwrap().proc.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let starts = lines(&log, "START");
        assert_eq!(starts.len(), 2, "{starts:?}");
        assert!(starts.iter().any(|l| l.contains("model=haiku")) && starts.iter().any(|l| l.contains("model=sonnet")));
        assert_eq!(lines(&log, "TURN").len(), 2, "one warm-up turn per lane");
        // The first fast task finds a warm process.
        run_with_calls(&brain, "open CALLME notepad").await;
        assert_eq!(lines(&log, "START").len(), 2, "no cold start");
        assert_eq!(brain.fast_slot.lock().unwrap().last_warm, Some(true));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_dead_process_is_restarted_on_the_next_task() {
        let (exe, log) = stub("dead", 10);
        let brain = CliBrain::with_exe(exe, Some("sonnet"));
        run(&brain, "task one").await;
        let mut proc = brain.slot.lock().unwrap().proc.take().unwrap();
        let _ = proc.child.start_kill();
        let _ = proc.child.wait().await;
        brain.slot.lock().unwrap().proc = Some(proc);
        assert_eq!(run(&brain, "task two").await.text, "done 1");
        assert_eq!(lines(&log, "START").len(), 2);
    }
}

#[cfg(test)]
mod live {
    use super::*;
    /// `JARVIS_LIVE_SHOT=<jpeg> cargo test --lib live_claude_turn -- --ignored --nocapture`: one real turn through
    /// the real Claude Code on this machine (its own sign-in), timing the first action. Never runs in CI.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn live_claude_turn() {
        let Ok(shot) = std::env::var("JARVIS_LIVE_SHOT") else { return };
        use base64::Engine as _;
        let data = base64::engine::general_purpose::STANDARD.encode(std::fs::read(shot).unwrap());
        let brain = CliBrain::new(Some("sonnet")).unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(7)).await; // the warm spare is up
        // Task 1 and task 2 in the same session: task 2 refers to task 1 ("both tabs", "the recipe").
        for (n, words) in [(1u64, "Scroll down to the recipe on both tabs so I can have it on my screen."), (2, "Do you understand the task?")] {
            let turn = vec![json!({"role":"user","content":[
                {"type":"text","text":words},
                {"type":"image","source":{"type":"base64","media_type":"image/jpeg","data":data}}]})];
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Call>();
            let started = std::time::Instant::now();
            let watch = tokio::spawn(async move {
                let mut seen = Vec::new();
                while let Some(call) = rx.recv().await {
                    seen.push((started.elapsed().as_secs_f64(), call.name.clone(), call.arguments.clone()));
                }
                seen
            });
            let reply = brain.complete("live", n, &turn, tx).await.unwrap();
            let total = started.elapsed().as_secs_f64();
            let seen = watch.await.unwrap();
            println!("LIVE task{n} total={total:.2}s say={:?} calls={seen:?}", reply.text);
        }
    }

    #[test]
    fn bracket_repair_one_closer_off_still_runs_the_calls() {
        // The 1.5.32 K2 reply: the call object never closed before the `]` that ends "calls".
        let raw = r#"{"calls":[{"name":"clear","args":{}},{"name":"annotate","args":{"shapes":[{"art":{"parts":[{"shape":"disc","points":[{"x":0.5,"y":0.4}],"radius_px":18,"color":"red","filled":true}]}}]}],"say":"Launching.","final":true}"#;
        let r = parse_reply(raw);
        assert_eq!(r.calls.len(), 2, "{:?}", r.text);
        assert_eq!(r.text, "Launching.");
        assert!(r.finish);
        // a stray closer is dropped, a good reply is untouched
        assert_eq!(repair_brackets(r#"{"a":[1,2]]}"#), r#"{"a":[1,2]}"#);
        let good = r#"{"say":"a } ] b","calls":[]}"#;
        assert_eq!(repair_brackets(good), good);
    }

    #[test]
    fn bracket_repair_streaming_scanner_emits_the_call_the_model_left_open() {
        let raw = r#"{"calls":[{"name":"clear","args":{}},{"name":"annotate","args":{"shapes":[{"x":1}]}],"say":"ok"}"#;
        let mut scanner = CallScanner::default();
        let got = scanner.feed(raw);
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(serde_json::from_str::<Value>(&got[1]).is_ok(), "{}", got[1]);
        assert!(scanner.closed);
    }
}

#[cfg(test)]
mod draw_cap_tests {
    use super::*;
    #[test]
    fn short_form_open_url_takes_query_and_any_string() {
        use super::tools;
        use serde_json::json;
        for (args, want) in [
            (json!({"query":"weather Sydney today"}), "https://www.google.com/search?q=weather+Sydney+today"),
            (json!({"q":"weather"}), "https://www.google.com/search?q=weather"),
            (json!({"site":"bom.gov.au"}), "bom.gov.au"),
            (json!({"target":"youtube.com"}), "youtube.com"),
        ] {
            match tools::update("open_url", args).expect("accepted") {
                crate::control::Update::SemanticAction { target, .. } => assert_eq!(target, want),
                other => panic!("wrong update {other:?}"),
            }
        }
        assert!(tools::update("open_url", json!({})).is_err());
        assert!(tools::update("open_url", json!({"target":"  "})).is_err());
    }

    #[test]
    fn preview_parts_cut_at_every_closed_element() {
        let svg = r#"<svg viewBox="0 0 100 100"><g id="body"><path d="M0 0L10 10" fill="red"/><circle cx="5" cy="5" r="2"/><path d="M1"#;
        let (n, cut) = super::preview_cut(svg);
        assert_eq!(n, 2);
        assert!(svg[..cut].ends_with("r=\"2\"/>"));
        let shapes = super::tools::svg_draw(&serde_json::json!({"svg": &svg[..cut], "preview": true})).unwrap();
        assert_eq!(shapes.len(), 1);
    }

    #[test]
    fn preview_parts_partial_svg_is_read_while_streaming() {
        let open = r#"{"name":"draw","args":{"svg":"<svg viewBox=\"0 0 1600 900\"><g id=\"body\"><rect fill=\"red\"/></g><g id=\"fin\"><pa"#;
        let svg = partial_draw_svg(open).unwrap();
        assert!(svg.starts_with("<svg viewBox=\"0 0 1600 900\"><g id=\"body\">"), "{svg}");
        assert!(partial_draw_svg(r#"{"name":"click","args":{"svg":"<g>"#).is_none());
        // A cut-off escape at the end is dropped, not an error.
        assert!(partial_draw_svg(r#"{"name": "draw", "args": {"svg": "<svg><g id=\"a\"></g>\"#).is_some());
    }

    static PREVIEWS: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());
    fn record_preview(shapes: Vec<crate::overlay::OverlayShape>) -> bool {
        PREVIEWS.lock().unwrap().push(shapes.len());
        true
    }

    #[test]
    fn preview_parts_show_before_the_draw_call_finishes() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut s = CallStream::new(tx).preview_to(record_preview);
        s.feed(r#"{"calls":[{"name":"draw","args":{"svg":"<svg viewBox=\"0 0 1600 900\"><g id=\"body\"><rect x=\"700\" y=\"200\" width=\"200\" height=\"400\" fill=\"red\"/></g>"#);
        assert_eq!(PREVIEWS.lock().unwrap().as_slice(), &[1], "the body shows as soon as it closes");
        assert!(rx.try_recv().is_err(), "the real draw call has not gone out yet");
        std::thread::sleep(std::time::Duration::from_millis(130));
        s.feed(r#"<g id=\"fin\"><path d=\"M700 600 L650 700 L700 650 Z\" fill=\"blue\"/></g>"#);
        assert_eq!(PREVIEWS.lock().unwrap().as_slice(), &[1, 2], "the fin joins it");
        s.feed(r#"</svg>"}}],"say":"Here's a rocket."}"#);
        assert_eq!(rx.try_recv().unwrap().name, "draw", "then the finished drawing replaces the preview");
    }

    #[test]
    fn preview_parts_show_a_shape_whose_gradient_comes_later() {
        let svg = r##"<svg viewBox="0 0 1600 900"><g id="sun"><circle cx="800" cy="300" r="120" fill="url(#glow)"/></g>"##;
        let early = super::preview_fill_missing(svg);
        assert!(early.contains("fill=\"#9aa0a6\""), "{early}");
        let shapes = super::tools::svg_draw(&serde_json::json!({"svg": &early, "preview": true})).unwrap();
        assert_eq!(shapes.len(), 1, "the sun shows before its gradient is written");
        let full = r##"<svg><defs><radialGradient id="glow"><stop offset="0" stop-color="#ff0"/></radialGradient></defs><g id="sun"><circle fill="url(#glow)"/></g>"##;
        assert_eq!(super::preview_fill_missing(full), full, "a gradient already written is kept");
        let late = r##"<svg viewBox="0 0 1600 900"><g id="sun"><circle cx="800" cy="300" r="120" fill="url(#glow)"/></g><defs><radialGradient id="glow"><stop offset="0" stop-color="#ff0"/></radialGradient></defs></svg>"##;
        assert_eq!(super::tools::svg_draw(&serde_json::json!({"svg": late})).unwrap().len(), 1, "a <defs> after the groups still draws");
    }

    #[test]
    fn prompt_puts_defs_after_the_first_group() {
        assert!(system_prompt().contains("never open with <defs>"));
    }

    #[test]
    fn a_long_svg_draw_call_is_not_a_runaway_but_long_chatter_is() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut s = CallStream::new(tx);
        s.feed(r#"{"calls":[{"name":"draw","args":{"svg":"<svg viewBox=\"0 0 1600 900\">"#);
        s.feed(&"<path d=\\\"M0 0 L10 10\\\" fill=\\\"red\\\"/>".repeat(200));
        assert!(!s.runaway(), "a drawing in progress gets room");
    }

    #[test]
    fn a_long_typed_text_or_answer_is_not_a_runaway() {
        for start in [r#"{"calls":[{"name":"text","args":{"text":""#, r#"{"calls":[],"say":""#] {
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            let mut s = CallStream::new(tx);
            s.feed(start);
            s.feed(&"Dear Sam, see you then. ".repeat(80));
            assert!(!s.runaway(), "{start}");
        }
    }
}
