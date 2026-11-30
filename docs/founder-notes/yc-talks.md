# Founder notes: three YC talks

These notes inform product, pricing, launch and kill/continue calls for the taskbar pet. The approved plan is [`docs/memos/taskbar-agent-pet.md`](../memos/taskbar-agent-pet.md): a $12 early-access test, a gate of 30 or more form replies on 2026-11-26, and a kill line of fewer than 5 paid on 2026-11-30.

**How these notes were made.**

- Each talk's content comes from its YouTube auto-generated English captions, fetched with yt-dlp on 2026-11-23. None of the three videos has uploader-provided captions. No published summaries were used.
- Speaker names and roles come from each video's YouTube description. The captions give only first names or misspell them.
- Every quote is an exact substring of the caption transcript. A script checked each one against the caption paragraph its timestamp cites. Auto-captions drop punctuation and mishear some words; quotes keep them as captioned, and misheard names are noted in brackets.
- Each timestamp marks the start of the roughly 30-second caption paragraph containing the quote, so playback starts up to about 30 seconds early.
- Local transcripts, gitignored: `research_notes/YC founder talks/<video id>.transcript.txt`.

## 1. How to Get and Evaluate Startup Ideas

Jared Friedman, YC Group Partner. Startup School on the Y Combinator channel, 32:21, published 2022-11-17.

**Sources used:** [YouTube video](https://www.youtube.com/watch?v=Th8JoIan4dg); its auto-generated English captions, fetched 2026-11-23 (`Th8JoIan4dg.transcript.txt`); its YouTube description, for the speaker's name and role.

**TL;DR.** Jared covers the four most common startup-idea mistakes, 10 key questions for grading an idea, and seven recipes for finding one. Ideas that come from your own expertise or an unusual vantage point beat brainstormed ones, and competition, boredom and difficulty are often good signs. When doubt remains, the only reliable test is to launch.

**Key highlights**

1. **The top failure is a solution in search of a problem.** "the most common mistake is just building something that doesn't solve a real problem for your users" ([01:39](https://www.youtube.com/watch?v=Th8JoIan4dg&t=99s))
2. **Start from a problem, not a technology.** "fall in love with a problem the best way to find a startup idea is to start with a high quality problem" ([02:45](https://www.youtube.com/watch?v=Th8JoIan4dg&t=165s))
3. **Tar-pit ideas look easy, which is why they trap people.** The meetup-planning app has been pitched to YC "for like 20 years". "they're very tantalizing from a distance because they're so superficially plausible as startup ideas" ([03:52](https://www.youtube.com/watch?v=Th8JoIan4dg&t=232s))
4. **Judge an idea for your team, not in the abstract.** PlanGrid fit because co-founder Tracy had worked in the construction industry. "and instead I would think about this exercise as an exercise to pick a good idea for your team" ([07:36](https://www.youtube.com/watch?v=Th8JoIan4dg&t=456s))
5. **Boring spaces are underpicked.** His contrast is apps for finding restaurants or the next song. "because most Founders shy away from ideas like this boring ideas like payroll software have a much higher hit rate than fun ideas" ([16:22](https://www.youtube.com/watch?v=Th8JoIan4dg&t=982s))
6. **Competition usually means the market is real.** Dropbox entered after about 20 cloud file-storage companies, because its founder Drew had a specific insight the existing products had missed. "when founders go into spaces with no existing competitors they often find out that the reason that there are no competitors is because no one wants the product" ([18:03](https://www.youtube.com/watch?v=Th8JoIan4dg&t=1083s))
7. **Strong ideas are noticed, not brainstormed.** "at least 70 percent of them have their startup ideas organically rather than by like sitting down and explicitly trying to think of a startup idea" ([19:43](https://www.youtube.com/watch?v=Th8JoIan4dg&t=1183s))
8. **The final test is a launch, not more analysis.** "typically the only way to know for sure if your startup idea is good is to Just Launch it and find out" ([31:47](https://www.youtube.com/watch?v=Th8JoIan4dg&t=1907s))

**Apply to this project**

- **Mon 11-24 form.** Jared's first test is whether the problem is real for people other than the founder. Ask about the last time an agent sat blocked and what it cost. Polite interest does not count as an answer.
- **Wed 11-26 gate.** The memo treats fewer than 30 replies as a distribution failure, not a product verdict. Jared's test applies to the replies you do get: if fewer than a third run two or more agents daily, the problem may be real only for you.
- **Thu 11-27 to Fri 11-28 offer.** One of his 10 questions is "do you want this personally do you know people personally who want this". That is why the $12 offer goes to respondents who described the pain, and why the ask is payment rather than encouragement. The talk does not cover pricing, so $12 stays the memo's bet.
- **Sun 11-30 count.** The $12 link to warm respondents is the launch he calls for. Fewer than 5 paid is the answer, not a reason to extend the test.
- **Wedge.** Founder-market fit and organically noticed ideas support building the version you already need every day: Claude Code and Codex, five pet states, a click to the right terminal. His Dropbox example asks which insight the incumbents missed. Here the candidate insight is a pet on the taskbar edge that points at the agent needing you, and the test decides whether it holds.

## 2. Tips For Technical Startup Founders

Diana Hu, YC Group Partner and formerly CTO of Escher Reality, which was acquired by Niantic. Startup School on the Y Combinator channel, 28:12, published 2023-04-21.

**Sources used:** [YouTube video](https://www.youtube.com/watch?v=rP7bpYsfa6Q); its auto-generated English captions, fetched 2026-11-23 (`rP7bpYsfa6Q.transcript.txt`; the captions render Escher Reality as "Azure reality"); its YouTube description, for the speaker's name and role.

**TL;DR.** Diana covers the technical founder's role, then how to build at each stage: ideating, building an MVP, and launching. Her rule at every stage is speed: show a rough prototype within days, use boring off-the-shelf tools, do things that don't scale, and treat a paying commitment as the MVP's goal.

**Key highlights**

1. **A prototype exists to be shown, not perfected.** It does not even have to work fully; meanwhile the CEO co-founder lines up users to show it to over the next couple of days. "the goal here is to build a prototype as soon as possible with the singular Focus to build something to show and demo to users" ([04:30](https://www.youtube.com/watch?v=rP7bpYsfa6Q&t=270s))
2. **Overbuilding is the classic prototype mistake.** "you don't want to overbuild at this stage" ([07:20](https://www.youtube.com/watch?v=rP7bpYsfa6Q&t=440s))
3. **The MVP's goal is a commitment, ideally payment.** "ideally what that commitment looks like is getting them to pay" ([09:00](https://www.youtube.com/watch?v=rP7bpYsfa6Q&t=540s))
4. **Hiring before launch slows the launch.** "it's gonna actually slow you down in terms of launching quickly" ([09:34](https://www.youtube.com/watch?v=rP7bpYsfa6Q&t=574s))
5. **Do onboarding by hand instead of automating it.** Her example is Stripe at launch, with the founders processing every manual request and filling out bank forms. "avoid things like automatic self onboarding because that adds a lot of engineering" ([11:49](https://www.youtube.com/watch?v=rP7bpYsfa6Q&t=709s))
6. **Ship a 90/10 slice, not bugs.** Restrict the first version along limited dimensions: situations, data types, functionality, user types, devices or geography. "launching quickly I created a 9010 solution I don't mean creating bugs I still want it good enough" ([12:57](https://www.youtube.com/watch?v=rP7bpYsfa6Q&t=777s))
7. **Pick the stack you can ship fastest with, and use off-the-shelf parts.** She names Auth0 (captioned "auth zero") for authentication, Stripe for payments, React Native for cross-platform, AWS or GCP for cloud, and Webflow for landing pages. Analytics should stay as simple as "keep it super simple something like Google analytics amplitude mix panel" ([20:09](https://www.youtube.com/watch?v=rP7bpYsfa6Q&t=1209s)). "choose what you're dangerous enough and comfortable to launch quickly" ([15:10](https://www.youtube.com/watch?v=rP7bpYsfa6Q&t=910s))
8. **Only tech choices tied to customer promises are permanent.** Her own startup rewrote and threw away code. If the product works and gets users, the tech choices don't matter as much. "the only Tech choices that matter are the ones tied to your customer promises" ([19:03](https://www.youtube.com/watch?v=rP7bpYsfa6Q&t=1143s))

**Apply to this project**

- **Wedge spec.** Two agents, five pet states and one taskbar edge is her 90/10 slice. Everything on the memo's *Flagged for later* list stays there until after the Nov 30 count.
- **Tue 11-25 to Wed 11-26 demo.** Build it to show, not to finish. Reuse the repo's Go readers and the agents' own hooks; overbuilding the renderer is the mistake she names.
- **Stack.** Choose what you can ship fastest with: Go and the existing `internal/win` window code. A new framework for a two-day demo fails her speed rule.
- **Mon 11-24 outreach.** Do things that don't scale: post by hand, DM by hand, and onboard the first users yourself rather than building self-onboarding. If you track anything, use an off-the-shelf tool.
- **Thu 11-27 to Fri 11-28 $12 link.** Payment is the commitment she names as the MVP's goal, so the payment link is the right test, not more survey answers.

## 3. Unconventional Advice for Founders

Garry Tan, President and CEO of Y Combinator. Stanford eCorner, 48:18, published 2023-10-18.

**Sources used:** [YouTube video](https://www.youtube.com/watch?v=Y4yMc99fpfY); its auto-generated English captions, fetched 2026-11-23 (`Y4yMc99fpfY.transcript.txt`; the captions render his name as "Gary"); its YouTube description, for the speaker's name and role.

**TL;DR.** Garry argues that a founder's unexamined history becomes the company's culture, that ideas which become huge sound stupid at first, and that the earliest wins come from staying small and doing unscalable things yourself. He tells founders to answer customers like real people, ignore what the press says is hot, and work on what they uniquely know.

**Key highlights**

1. **The company inherits whatever the founder hasn't fixed.** He traces how he handled conflict at his own startup to his upbringing, and urges founders to get therapy early because it costs far less than it seems: "so get therapy early it sounds really expensive" ([12:57](https://www.youtube.com/watch?v=Y4yMc99fpfY&t=777s)). "you've all probably heard like startups end up taking on the personality of their Founders" ([12:23](https://www.youtube.com/watch?v=Y4yMc99fpfY&t=743s))
2. **Ideas that become huge sound stupid when they are small.** His examples are the iPod dismissed as an over-hyped MP3 player, and Google on campus when "none of us believed it would make a dollar". "they sound actually stupid or like literally they don't make sense sometimes" ([19:08](https://www.youtube.com/watch?v=Y4yMc99fpfY&t=1148s))
3. **Press coverage is a thirdhand, delayed account.** He misjudged a company (captioned "paler"; from context, Palantir) that Peter Thiel was bankrolling right after selling PayPal, because nobody was writing about selling enterprise software to three-letter agencies: "so it couldn't possibly be big um and I got it exactly wrong" ([18:34](https://www.youtube.com/watch?v=Y4yMc99fpfY&t=1114s)). "pretty much everything out there that you could read in media um it is literally the thirdhand account of what happened 6 months ago" ([18:01](https://www.youtube.com/watch?v=Y4yMc99fpfY&t=1081s))
4. **Start absurdly small and grow by what you can absorb.** In his Katamari Damacy metaphor, you pick up what is smaller than your ball: "to pick up something too big uh not only do you not pick it up you bounce off of it and your ball gets smaller" ([31:46](https://www.youtube.com/watch?v=Y4yMc99fpfY&t=1906s)). "when these startups actually start they start off incredibly small" ([32:18](https://www.youtube.com/watch?v=Y4yMc99fpfY&t=1938s))
5. **Being small is the advantage.** Founders "try to emulate the Microsoft product homepage" ([36:46](https://www.youtube.com/watch?v=Y4yMc99fpfY&t=2206s)) when they should act like the real humans they are, and being "small means that you can have super extreme fanatical customer support" ([37:19](https://www.youtube.com/watch?v=Y4yMc99fpfY&t=2239s)). "even when you're small act small you need to do unscalable things" ([36:13](https://www.youtube.com/watch?v=Y4yMc99fpfY&t=2173s))
6. **Answer customers within minutes.** "we would aim to reply to every single email within 10 minutes of receiving it" ([38:28](https://www.youtube.com/watch?v=Y4yMc99fpfY&t=2308s)). His evidence is a study of Usenet (captioned "uset"): "if someone posted and did not get a reply only 16% of people would come back to that Forum" ([39:01](https://www.youtube.com/watch?v=Y4yMc99fpfY&t=2341s)). With even one reply, 26 percent came back.
7. **Skip the deferred life plan.** He rejects the get-rich-first, do-good-later path and credits Kleiner Perkins partner Randy Komisar (captioned "Randy Kar") and his book *The Monk and the Riddle*. "you do not have to live on the Deferred life plan you can actually just go and do the thing" ([43:26](https://www.youtube.com/watch?v=Y4yMc99fpfY&t=2606s))
8. **Work on what you uniquely know, not what is trending.** His best bets looked weird early: Kyle of Cruise Automation (captioned "Cruz") on self-driving cars, and Brian Armstrong reading the Satoshi Nakamoto white paper. "ignore all of that and then focus on you know what do I uniquely know and what do I believe in" ([47:16](https://www.youtube.com/watch?v=Y4yMc99fpfY&t=2836s))

**Apply to this project**

- **Mon 11-24 outreach.** Learn from the people running agents, not from launch coverage or star counts; Garry calls press a thirdhand account.
- **Demo scope.** Start Katamari-small: two agents, five pet states. Pulling in the memo's *Flagged for later* list now is the too-big object you bounce off.
- **Thu 11-27 to Fri 11-28 selling window.** Reply to every form question, DM and checkout question within 10 minutes. It is the one measured finding in the talk, and it costs nothing.
- **Launch timing.** Send the payment link on schedule even if the installer is rough. Waiting for polish is a small deferred life plan.
- **Idea doubt.** A reaction that the pet sounds silly is weak evidence in either direction. Decide with the Nov 26 replies and the checkout answers.
- **Why this project.** The pet grew out of your own habit of running `/usage` in every harness. That is the "what do I uniquely know" thread; keep the product tied to it.

## When to remind me

| Moment | Read | What it says | What to do |
|---|---|---|---|
| **Idea doubt** (is a taskbar pet silly?) | Talk 3, highlight 2 ([19:08](https://www.youtube.com/watch?v=Y4yMc99fpfY&t=1148s)); Talk 1, highlight 7 ([19:43](https://www.youtube.com/watch?v=Th8JoIan4dg&t=1183s)); Talk 2, highlight 1 ([04:30](https://www.youtube.com/watch?v=rP7bpYsfa6Q&t=270s)) | Big ideas sound stupid early; strong ideas are noticed in your own work; show a rough prototype to users. | Let the Nov 26 replies and checkout answers decide, not opinions about how the pet looks. |
| **Pricing** (the $12 link, later prices) | Talk 2, highlight 3 ([09:00](https://www.youtube.com/watch?v=rP7bpYsfa6Q&t=540s)) | Payment is the commitment an MVP should seek. Talks 1 and 3 do not cover pricing, and none of the three gives a price level. | Keep asking for money. Treat $12 as the memo's bet, not as advice from these talks. |
| **Launch delay** (one more feature first) | Talk 2, highlights 2, 4, 6, 7 ([07:20](https://www.youtube.com/watch?v=rP7bpYsfa6Q&t=440s), [09:34](https://www.youtube.com/watch?v=rP7bpYsfa6Q&t=574s), [12:57](https://www.youtube.com/watch?v=rP7bpYsfa6Q&t=777s), [15:10](https://www.youtube.com/watch?v=rP7bpYsfa6Q&t=910s)); Talk 1 ([05:27](https://www.youtube.com/watch?v=Th8JoIan4dg&t=327s)); Talk 3, highlight 7 ([43:26](https://www.youtube.com/watch?v=Y4yMc99fpfY&t=2606s)) | Don't overbuild or hire first; ship a 90/10 slice on a stack you know. Jared: "but more dangerous is the founders on the opposite side of the spectrum who sit around waiting for the perfect startup idea". Garry: skip the deferred life plan. | Ship the demo and the payment link on the memo's dates, rough edges included. |
| **Kill/continue** (Sun 11-30) | Talk 1, highlight 8 ([31:47](https://www.youtube.com/watch?v=Th8JoIan4dg&t=1907s)) | The only way to know is to launch and find out. Talk 2 does not cover it. Talk 3's "learning or earning very very important" ([25:09](https://www.youtube.com/watch?v=Y4yMc99fpfY&t=1509s)) is about when to leave a job, not a product verdict. | Apply the memo's line as written: fewer than 5 paid after 30 or more replies means change direction, with no extension. |
