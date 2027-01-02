--------------------------- MODULE PlaybackHandoff ---------------------------
(* One member's devices moving playback between them.                          *)
(* API steps are single SQL statements in workers/api/src/member_devices.rs,   *)
(* in the order device_sync runs them in workers/api/src/worker_entry.rs.      *)
(* Player steps are functions in apps/web/src/lib/player/connect.svelte.ts.    *)
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    Device,       \* playback session ids
    First,        \* the device that plays at the start
    MaxSeq,       \* bound: moves asked for in one run
    Departures,   \* bound: times a device leaves or is evicted in one run
    LateSyncs,    \* bound: syncs that reach the database after the player gave up on them
    LateSignOffs, \* TRUE lets a sign-off reach the database at any time after its page is back
    ResumeAnytime, \* TRUE lets a member resume a paused device while a move is under way, see Resume
    Alone,        \* TRUE: the first device plays alone at the start, and the others open later
    Lost,         \* TRUE: and it is out of reach by then, so only its name is left
    Anyway,       \* TRUE lets the member start although a device that played alone may still sound
    \* Each guard is TRUE while its clause is in the code. check.py reads them from the source.
    HeardFirst, FreshReport, ReportedPaused, KeepsReceiver,             \* STEP_SQL
    TakesOnlyAnswers, AnswersThisMove, StartWentOut,                    \* STEP_SQL, on what the report had heard
    WaitsForSounding, WaitsForSource, CarriesWaits, KeepsOwnStart,      \* HANDOFF_SQL
    StartCountsAsSound,                                                 \* localState
    AsksAfterPause, AsksAfterLeaving,                                   \* sync, start
    StopsUnheard, DropsOldReplies,                                      \* expire, sync
    IgnoresOldSignOffs, KeepsNewestVisit,                               \* REMOVE_SQL, UPSERT_SQL
    KeepsNames, AloneUnlessItKnows, KeepsNewerNames, KeepsItsLimit,     \* UPSERT_SQL, REMOVE_SQL, BESIDE_SQL
    WaitsForNames, HoldsForAlone, AsksToWait, AsksWhenUnsure            \* HANDOFF_SQL, STEP_SQL, waitsForSolo, reclaim

VARIABLES
    h,        \* member_handoffs: the member's newest handoff
    row,      \* member_devices, by device
    mail,     \* device_commands: the devices with a pause waiting
    lease,    \* playback_leases: the device the account's stream belongs to
    sounding, \* the player makes sound
    starting, \* "no", "yes" (apply runs a start) or "stopping" (a newer handoff cancelled it)
    mine,     \* pressing play resumes here without a handoff: nothing made it yield its grant
    unsaid,   \* the devices that sound again but whose row still says paused
    seen,     \* the newest handoff this player heard of
    told,     \* the newest handoff the last reply settled here, sent back as `heard`
    accepted, \* the newest handoff whose start sounded here
    beside,   \* the last reply showed this player another page, so it stops by itself out of reach
    unsure,   \* what the last reply said of another device that played alone: "lost", "heard" of again, or "no" such one. Kept only where Anyway holds
    risked,   \* the devices that the member chose to start beside, although they may sound out of reach
    sync,     \* the one sync in flight per player
    late,     \* a sync the player gave up on that the API still runs
    lates,
    gone      \* how many departures there were, how often each page signed off, and the sign-offs still on their way

vars == <<h, row, mail, lease, sounding, starting, mine, unsaid, seen, told, accepted, beside, unsure, risked, sync, late, lates, gone>>
api == <<h, row, mail, lease>>
player == <<sounding, starting, mine, unsaid, seen, told, accepted, beside, unsure, risked>>

Idle == [at |-> "idle"]

(* taken: taken_seq = h.seq. An older or empty taken_seq passes no check, so both are FALSE. *)
(* took: taken_at is set. heard: taken_at >= h.created_at. fresh: state_at > taken_at.       *)
(* kept: dropped from the list, but a move that is under way needs the row.                  *)
(* visit: how often its page had signed off by its newest report.                            *)
(* solo: it played alone by its newest report. named: its row is gone and left its name in member_away.     *)
NoRow == [live |-> FALSE, kept |-> FALSE, paused |-> TRUE, taken |-> FALSE, took |-> FALSE, heard |-> FALSE, fresh |-> FALSE, visit |-> 0,
          solo |-> FALSE, named |-> FALSE]

Init ==
    /\ h = [seq |-> 0, dest |-> First, source |-> First, waits |-> {}, delivered |-> FALSE, open |-> FALSE, back |-> {}, holds |-> FALSE]
    /\ row = [d \in Device |-> IF Lost /\ d = First THEN [NoRow EXCEPT !.named = TRUE]
                             ELSE IF Alone /\ d # First THEN NoRow ELSE [NoRow EXCEPT !.live = TRUE, !.paused = (d # First), !.solo = Alone]]
    /\ mail = {} /\ lease = {First}
    /\ sounding = [d \in Device |-> d = First]
    /\ starting = [d \in Device |-> "no"] /\ mine = [d \in Device |-> d = First] /\ unsaid = {}
    /\ seen = [d \in Device |-> 0] /\ told = [d \in Device |-> 0] /\ accepted = [d \in Device |-> 0]
    /\ beside = [d \in Device |-> ~Alone] /\ unsure = [d \in Device |-> "no"] /\ risked = {}
    /\ sync = [d \in Device |-> Idle] /\ late = [d \in Device |-> Idle]
    /\ lates = 0 /\ gone = [count |-> 0, visit |-> [d \in Device |-> 0], byes |-> {}]

StartComing(d) == sync[d].at = "replied" /\ sync[d].start
MaySound(d) == sounding[d] \/ starting[d] # "no" \/ StartComing(d)

\* It played alone by its newest report, so the API's word is that it may go on out of reach.
PlaysAlone(d) == row[d].solo /\ ~row[d].paused

------------------------------------------------------------------------------
\* HANDOFF_SQL: play on `dst` what `src` has. Any device can ask: a receiver whose start failed asks for the one that was
\* stopped for it. `after` is that one asking for itself, once the move that stopped it has started nothing, or the device
\* that waits asking again before its request ends. `back` has the devices that played or were about to.
\* A request holds for the devices that played alone when they were last heard of, unless the member chose to start beside
\* them, or moves what plays now: that adds no second device. One that plays or starts already waits for nothing.
Request(dst, src, after, anyway, picks) ==
    /\ h.seq < MaxSeq
    \* A song picked on a device that plays asks like any other pick, and that device plays on until its turn.
    /\ picks => src = dst /\ sounding[dst] /\ risked = {}
    /\ row[dst].live /\ (row[src].live \/ (after /\ row[src].kept /\ PlaysAlone(src)))
    /\ ResumeAnytime \/ unsaid \subseteq {src}
    \* A page can name another device only once a reply has listed it.
    /\ src = dst \/ \E d \in Device : beside[d]
    /\ after => (h.seq > 0 /\ ~h.delivered /\ (dst = h.dest \/ (dst = src /\ src \in h.back)))
    /\ LET lost == {d \in Device \ {dst} : row[d].named \/ (row[d].kept /\ PlaysAlone(d))}
           moves == src # dst /\ row[src].live /\ ~row[src].paused /\ lost # {}
           playsHere == sounding[dst] \/ starting[dst] # "no"
           holds == AsksToWait /\ ~anyway /\ ~moves /\ (picks \/ ~playsHere)
           sound == {d \in Device \ {dst} : row[d].live /\ (~row[d].paused \/ (dst = src /\ ~after /\ d \in lease))}
                    \cup (IF WaitsForNames /\ holds THEN lost ELSE {})
           \* A device whose row is gone is waited for only when the request comes from the one that sent it the music.
           \* See Evict: a dropped device has stopped by itself.
           unanswered == {w \in h.waits : IF h.delivered THEN w = h.dest /\ (holds \/ ~row[w].named)
                             ELSE IF ~row[w].live THEN MaySound(w) /\ ~row[w].named /\ ~row[w].kept
                             ELSE ~(row[w].taken /\ row[w].paused /\ row[w].fresh)}
           waits == (IF WaitsForSounding THEN sound ELSE {}) \cup (IF WaitsForSource THEN {src} \ {dst} ELSE {})
                    \cup (IF ~CarriesWaits THEN {} ELSE IF KeepsOwnStart THEN unanswered ELSE unanswered \ {dst})
       IN /\ h' = [seq |-> h.seq + 1, dest |-> dst, source |-> src, waits |-> waits,
                    delivered |-> FALSE, open |-> TRUE, holds |-> holds,
                    back |-> h.back \cup {d \in Device : MaySound(d) \/ ~row[d].paused \/ (h.seq > 0 /\ d = h.dest)}]
          /\ mail' = mail \cup (waits \ {dst})
          /\ risked' = IF anyway THEN risked \cup lost ELSE risked
          \* A player that was told to start beside another device takes that back before it asks for something new, and asks
          \* for nothing once it has started.
          /\ risked # {} => ~playsHere
          /\ sync' = IF risked # {} /\ StartComing(dst) THEN [sync EXCEPT ![dst].start = FALSE] ELSE sync
    /\ row' = [d \in Device |-> [row[d] EXCEPT !.taken = FALSE, !.heard = FALSE]]
    \* What a silent player asks for itself replaces what it had selected.
    /\ mine' = [mine EXCEPT ![dst] = @ /\ (src # dst \/ sounding[dst] \/ starting[dst] # "no")]
    /\ UNCHANGED <<lease, sounding, starting, unsaid, seen, told, accepted, beside, unsure, late, lates, gone>>

\* Left out, see SKILL.md: a request that ends before the devices around a start beside a lost one have heard of it. Either a
\* third device asked, or the lost one is back, and its first sync and one of the device that asked both still run.
EndsUnheard == risked # {} /\ (\/ \E d \in Device \ (risked \cup {h.dest}) : MaySound(d)
                              \/ \E d \in risked : row[d].live /\ MaySound(d) /\ seen[d] < accepted[h.dest] /\ sync[h.dest].at # "idle")

\* Thirty seconds after the request its start can no longer go out. The player gives up on a reply after thirty seconds too,
\* so an older start is no longer on its way. Only a member who starts beside another device needs that.
Expire ==
    /\ h.open /\ ~h.delivered /\ ~EndsUnheard
    /\ h' = [h EXCEPT !.open = FALSE]
    /\ sync' = [d \in Device |-> IF risked # {} /\ StartComing(d) THEN Idle ELSE sync[d]]
    /\ UNCHANGED <<row, mail, lease, player, late, lates, gone>>

\* CANCEL_SQL: the member no longer wants the start that waits, so whoever comes back plays on. A start from an earlier
\* request that is still on its way does nothing here any more: see `dropped` in receive.
Cancel ==
    /\ h.open /\ ~h.delivered /\ h.holds /\ ~EndsUnheard
    /\ h' = [h EXCEPT !.open = FALSE] /\ mail' = mail \ h.waits
    /\ sync' = IF StartComing(h.dest) THEN [sync EXCEPT ![h.dest].start = FALSE] ELSE sync
    /\ UNCHANGED <<row, lease, player, late, lates, gone>>

\* A lease lapses 45 seconds after its holder's last heartbeat.
Lapse ==
    /\ \E d \in lease : ~sounding[d]
    /\ lease' = {}
    /\ UNCHANGED <<h, row, mail, player, sync, late, lates, gone>>

------------------------------------------------------------------------------
\* sync: localState is read when the request leaves. A paused report yields the grant, because the API stops
\* waiting for a device that says it is paused.
Send(d) ==
    /\ sync[d].at = "idle"
    /\ sync' = [sync EXCEPT ![d] = [at |-> "sent",
           paused |-> ~sounding[d] /\ (StartCountsAsSound => starting[d] = "no"),
           accepted |-> accepted[d], heard |-> told[d], visit |-> gone.visit[d], bounded |-> beside[d]]]
    /\ mine' = [mine EXCEPT ![d] = @ /\ (sounding[d] \/ starting[d] # "no" \/ (~AsksAfterPause /\ (accepted[d] = 0 \/ accepted[d] # seen[d])))]
    /\ UNCHANGED <<api, sounding, starting, unsaid, seen, told, accepted, beside, unsure, risked, late, lates, gone>>

\* UPSERT_SQL: state_at is the database clock, however old the report is. A device is alone unless it says that it knows of
\* another page and one is there.
Upserted(d, report) == [row EXCEPT ![d] = [@ EXCEPT !.live = TRUE, !.kept = FALSE, !.named = FALSE, !.paused = report.paused, !.fresh = row[d].took,
                                               !.solo = ~report.paused /\ ((AloneUnlessItKnows /\ ~report.bounded) \/ \A e \in Device \ {d} : ~row[e].live),
                                               !.visit = IF KeepsNewestVisit /\ @ > report.visit THEN @ ELSE report.visit]]

\* STEP_SQL, delivered: what each device in `waits` must have shown before the start goes out. See Evict: one that has
\* been silent for 45 seconds has stopped by itself, unless it played alone.
Silent(w) ==
    \/ row[w].kept /\ ~(HoldsForAlone /\ h.holds /\ PlaysAlone(w))
    \/ /\ row[w].live
       /\ HeardFirst => row[w].taken
       /\ FreshReport => row[w].fresh
       /\ ReportedPaused => row[w].paused

\* STEP_SQL: every branch reads the rows as they were when the statement began.
Steps(d, report) ==
    LET me == row[d]
        toMe == h.seq > 0 /\ h.dest = d
        yes == toMe /\ h.delivered /\ report.accepted = h.seq
        \* A "paused" from before this device knew of the move, or of its start, answers nothing.
        knows == me.live /\ report.paused /\ report.heard >= h.seq
        after == me.fresh /\ me.heard /\ (toMe \/ me.taken)
        take == h.seq > 0 /\ ~me.taken /\ IF toMe THEN ~me.heard \/ yes ELSE TakesOnlyAnswers => knows
        answers == h.seq > 0 /\ (IF AnswersThisMove /\ me.paused THEN knows ELSE after) /\
            IF h.delivered THEN toMe /\ me.paused = (d \in h.waits) ELSE ~toMe /\ me.paused /\ d \in h.waits
        deliver == toMe /\ ~h.delivered /\ h.open /\ \A w \in h.waits \ {d} : Silent(w)
    IN /\ row' = IF take THEN [row EXCEPT ![d] = [@ EXCEPT !.taken = ~toMe \/ yes, !.took = TRUE,
                                                          !.heard = TRUE, !.fresh = ~toMe /\ TakesOnlyAnswers]] ELSE row
       /\ h' = IF deliver THEN [h EXCEPT !.delivered = TRUE, !.back = {}, !.waits = IF KeepsReceiver THEN {d} ELSE {}]
               ELSE IF answers THEN [h EXCEPT !.waits = IF me.paused THEN @ \ {d} ELSE {d}]
               ELSE h
       /\ mail' = mail \ {d}

Upsert(d) ==
    /\ sync[d].at = "sent"
    /\ row' = Upserted(d, sync[d])
    /\ sync' = [sync EXCEPT ![d].at = "upserted"]
    /\ unsaid' = IF sync[d].paused THEN unsaid ELSE unsaid \ {d}
    /\ UNCHANGED <<h, mail, lease, sounding, starting, mine, seen, told, accepted, beside, unsure, risked, late, lates, gone>>

\* BESIDE_SQL: a device that plays hears of another page for as long as its own row says that it knows of one.
Step(d) ==
    /\ sync[d].at = "upserted"
    /\ Steps(d, sync[d])
    /\ sync' = [sync EXCEPT ![d] = [at |-> "replied", seq |-> h.seq, dest |-> h.dest,
                    start |-> h'.delivered /\ ~h.delivered, pause |-> d \in mail, live |-> h'.delivered \/ h.open,
                    beside |-> (\E e \in Device \ {d} : row[e].live) \/ (KeepsItsLimit /\ ~row[d].paused /\ ~row[d].solo),
                    solo |-> IF ~Anyway THEN "no" ELSE IF \E e \in Device \ {d} : row[e].named \/ (row[e].kept /\ PlaysAlone(e)) THEN "lost"
                             ELSE IF \E e \in Device \ {d} : PlaysAlone(e) THEN "heard" ELSE "no",
                    heard |-> IF h.seq = 0 \/ h.dest # d \/ h'.delivered \/ ~StartWentOut THEN h.seq ELSE h.seq - 1]]
    /\ UNCHANGED <<lease, player, late, lates, gone>>

\* receive: a newer handoff to another device cancels a start, and pauses this device unless that handoff lapsed: the
\* reply with its pause can be lost. A pause or a start then runs in order.
Receive(d) ==
    /\ sync[d].at = "replied"
    /\ LET r == sync[d]
           newer == r.seq > seen[d]
           away == newer /\ r.dest # d
           quiet == r.pause \/ (away /\ r.live)
       IN /\ seen' = [seen EXCEPT ![d] = IF newer THEN r.seq ELSE @] /\ told' = [told EXCEPT ![d] = r.heard]
          /\ sounding' = [sounding EXCEPT ![d] = @ /\ ~quiet]
          /\ mine' = [mine EXCEPT ![d] = @ /\ ~(away /\ (~sounding[d] \/ quiet))]
          /\ starting' = [starting EXCEPT ![d] = IF r.start THEN "yes" ELSE IF @ = "yes" /\ (away \/ quiet) THEN "stopping" ELSE @]
          /\ beside' = [beside EXCEPT ![d] = r.beside] /\ unsure' = [unsure EXCEPT ![d] = r.solo]
          \* A device that is heard of again stops for the start beside it, or that start stops for a newer one here.
          /\ risked' = IF starting'[d] = "stopping" \/ (r.dest = d /\ \E e \in Device \ {d} : MaySound(e)) THEN risked ELSE risked \ {d}
    /\ sync' = [sync EXCEPT ![d] = Idle]
    /\ UNCHANGED <<api, unsaid, accepted, late, lates, gone>>

\* The request or its reply is lost. The API may still run a request the player gave up on.
Lose(d) ==
    /\ sync[d].at # "idle"
    /\ sync' = [sync EXCEPT ![d] = Idle]
    /\ \/ UNCHANGED <<late, lates>>
       \/ /\ sync[d].at \in {"sent", "upserted"} /\ lates < LateSyncs /\ late[d].at = "idle"
          /\ late' = [late EXCEPT ![d] = sync[d]]
          /\ lates' = lates + 1
    /\ UNCHANGED <<api, player, gone>>

LateUpsert(d) ==
    /\ late[d].at = "sent"
    /\ row' = Upserted(d, late[d])
    /\ late' = [late EXCEPT ![d].at = "upserted"]
    /\ UNCHANGED <<h, mail, lease, player, sync, lates, gone>>

LateStep(d) ==
    /\ late[d].at = "upserted"
    /\ Steps(d, late[d])
    /\ late' = [late EXCEPT ![d] = Idle]
    /\ UNCHANGED <<lease, player, sync, lates, gone>>

------------------------------------------------------------------------------
\* apply ends: the start sounds and takes the lease, or it fails, or it was cancelled. Or the member paused it here before
\* it sounded: then this device has the music all the same, so that no other one goes on, and stays silent.
Finish(d) ==
    /\ starting[d] # "no"
    /\ \E plays, paused \in BOOLEAN :
          /\ plays \/ paused => starting[d] = "yes"
          /\ ~(plays /\ paused)
          /\ sounding' = [sounding EXCEPT ![d] = plays]
          /\ accepted' = [accepted EXCEPT ![d] = IF plays \/ paused THEN seen[d] ELSE @]
          /\ lease' = IF plays THEN {d} ELSE lease
          /\ mine' = [mine EXCEPT ![d] = @ \/ plays]
          /\ risked' = IF plays THEN risked ELSE risked \ {d}
    /\ starting' = [starting EXCEPT ![d] = "no"]
    /\ UNCHANGED <<h, row, mail, unsaid, seen, told, beside, unsure, sync, late, lates, gone>>

Pause(d) ==
    /\ sounding[d]
    /\ sounding' = [sounding EXCEPT ![d] = FALSE] /\ unsaid' = unsaid \ {d}
    /\ risked' = IF starting[d] = "no" /\ ~StartComing(d) THEN risked \ {d} ELSE risked
    /\ UNCHANGED <<api, starting, mine, seen, told, accepted, beside, unsure, sync, late, lates, gone>>

Settled == (h.delivered \/ ~h.open) /\ \A d \in Device : ~StartComing(d) /\ starting[d] = "no"

\* The member resumes a paused track on the device that still holds the stream and has not yielded its grant. reclaim
\* asks for no handoff then, unless another device that played alone may sound. The member can have accepted that, and it
\* counts until that device is heard of again. The API dropped the row of a page that signed off, but the browser can bring that page back.
\* Unless ResumeAnytime, no move is under way then, and the next move is from this device or comes after its next report.
Resume(d) ==
    /\ ~sounding[d] /\ starting[d] = "no" /\ mine[d] /\ d \in lease /\ (row[d].live \/ gone.visit[d] > 0)
    /\ ResumeAnytime \/ (seen[d] = h.seq /\ Settled)
    /\ AsksWhenUnsure => unsure[d] = "no" \/ (unsure[d] = "lost" /\ risked # {})
    /\ sounding' = [sounding EXCEPT ![d] = TRUE] /\ unsaid' = unsaid \cup {d}
    /\ UNCHANGED <<api, starting, mine, seen, told, accepted, beside, unsure, risked, sync, late, lates, gone>>

\* UPSERT_SQL, evicted: no sync for 45 seconds. By then a player that knew of another page has stopped by itself, because
\* the API last answered it more than 43 seconds ago. One whose last answer showed no other page plays on, and its name is
\* kept if its last report said that it plays. A reply that is still on its way, to a page that sleeps, is too old to count.
\* A sign-off can still be on its way: the database carries out what the API gave up on. So can a sync, and that one is not
\* modelled. A request that holds for nobody ends within 30 seconds, and the player replaces it as soon as the API says that
\* a device that played alone has missed a sync, so no such device is evicted under it.
Evict(d) ==
    /\ gone.count < Departures /\ gone' = [gone EXCEPT !.count = @ + 1]
    /\ row[d].live
    /\ sync[d].at # "sent" /\ late[d].at = "idle"
    /\ StopsUnheard => (~MaySound(d) \/ (~beside[d] /\ ~row[d].paused /\ (h.open /\ ~h.delivered /\ d \in h.waits => h.holds)))
    /\ row' = [row EXCEPT ![d] = IF h.open /\ ~h.delivered /\ (d = h.source \/ (d \in h.waits /\ ~(h.holds /\ PlaysAlone(d))))
                                 THEN [@ EXCEPT !.live = FALSE, !.kept = TRUE]
                                 ELSE IF KeepsNames /\ PlaysAlone(d) THEN [NoRow EXCEPT !.named = TRUE, !.visit = row[d].visit] ELSE NoRow]
    /\ sync' = IF DropsOldReplies THEN [sync EXCEPT ![d] = Idle] ELSE sync
    /\ UNCHANGED <<h, mail, lease, player, late, lates>>

\* REMOVE_SQL: a sign-off names the visit that it ends, and removes only what its page said by then.
\* The start that a page waits for goes with it, and so do the pauses for the others.
Removed(d, visit) ==
    LET newer == IgnoresOldSignOffs /\ row[d].visit > visit
        ends == h.holds /\ h.dest = d /\ ~h.delivered
    IN IF newer /\ ~(row[d].named /\ ~(KeepsNewerNames /\ h.holds)) THEN UNCHANGED <<h, row, mail>>
       ELSE /\ row' = IF newer THEN row ELSE [row EXCEPT ![d] = NoRow]
            /\ h' = [h EXCEPT !.waits = @ \ {d}, !.open = @ /\ ~ends]
            /\ mail' = IF ends THEN mail \ h.waits ELSE mail

\* leave: the page is going away, so it is silent. The browser can bring it back before its sign-off arrives.
Leave(d) ==
    /\ gone.count < Departures
    /\ row[d].live
    /\ LET left == [gone EXCEPT !.count = @ + 1, !.visit[d] = @ + 1]
       IN \/ gone' = left /\ Removed(d, gone.visit[d])
          \/ LateSignOffs /\ gone' = [left EXCEPT !.byes = @ \cup {<<d, gone.visit[d]>>}] /\ UNCHANGED <<h, row, mail>>
    /\ sounding' = [sounding EXCEPT ![d] = FALSE]
    /\ starting' = [starting EXCEPT ![d] = "no"]
    /\ sync' = [sync EXCEPT ![d] = Idle] /\ unsaid' = unsaid \ {d} /\ risked' = risked \ {d}
    /\ mine' = [mine EXCEPT ![d] = @ /\ ~AsksAfterLeaving]
    /\ UNCHANGED <<lease, seen, told, accepted, beside, unsure, late, lates>>

SignOff ==
    \E bye \in gone.byes : Removed(bye[1], bye[2]) /\ gone' = [gone EXCEPT !.byes = @ \ {bye}]
                            /\ UNCHANGED <<lease, player, sync, late, lates>>

Next ==
    \/ \E dst, src \in Device, after, picks \in BOOLEAN, anyway \in {FALSE, Anyway} : Request(dst, src, after, anyway, picks)
    \/ Expire \/ Cancel \/ Lapse \/ SignOff
    \/ \E d \in Device : Send(d) \/ Upsert(d) \/ Step(d) \/ Receive(d) \/ Lose(d) \/ LateUpsert(d) \/ LateStep(d)
                         \/ Finish(d) \/ Pause(d) \/ Resume(d) \/ Evict(d) \/ Leave(d)

Others == Permutations(Device \ {First})
Spec == Init /\ [][Next]_vars

------------------------------------------------------------------------------
\* The promise: a second device never starts while another one sounds or may still start.
OneDevicePlays == \A d, e \in Device : d # e => ~(MaySound(d) /\ MaySound(e))

\* What is left of it when the member may choose to start beside a device that is out of reach. Nobody else sounds.
OnlyWhatWasChosen == \A d, e \in Device : d # e /\ MaySound(d) /\ MaySound(e) => d \in risked \/ e \in risked

\* The opposite of a promise. TLC must break it, or playback never moves in the model at all.
NeverMoves == \A d \in Device \ {First} : ~sounding[d]
=============================================================================
