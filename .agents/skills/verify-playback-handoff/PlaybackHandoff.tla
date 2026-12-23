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
    \* Each guard is TRUE while its clause is in the code. check.py reads them from the source.
    HeardFirst, FreshReport, ReportedPaused, KeepsReceiver,             \* STEP_SQL
    TakesOnlyAnswers, AnswersThisMove, StartWentOut,                    \* STEP_SQL, on what the report had heard
    WaitsForSounding, WaitsForSource, CarriesWaits, KeepsOwnStart,      \* HANDOFF_SQL
    StartCountsAsSound,                                                 \* localState
    AsksAfterPause, AsksAfterLeaving,                                   \* sync, start
    StopsUnheard, DropsOldReplies,                                      \* expire, sync
    IgnoresOldSignOffs                                                  \* REMOVE_SQL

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
    sync,     \* the one sync in flight per player
    late,     \* a sync the player gave up on that the API still runs
    lates,
    gone      \* how many departures there were, which pages signed off, and the sign-offs still on their way

vars == <<h, row, mail, lease, sounding, starting, mine, unsaid, seen, told, accepted, sync, late, lates, gone>>
api == <<h, row, mail, lease>>
player == <<sounding, starting, mine, unsaid, seen, told, accepted>>

Idle == [at |-> "idle"]

(* taken: taken_seq = h.seq. An older or empty taken_seq passes no check, so both are FALSE. *)
(* took: taken_at is set. heard: taken_at >= h.created_at. fresh: state_at > taken_at.       *)
(* kept: dropped from the list, but a move that is under way needs the row.                  *)
(* newer: taken_seq is empty after taken_at was set, or newer than the sign-off on its way.  *)
NoRow == [live |-> FALSE, kept |-> FALSE, paused |-> TRUE, taken |-> FALSE, took |-> FALSE, heard |-> FALSE, fresh |-> FALSE, newer |-> FALSE]

Init ==
    /\ h = [seq |-> 0, dest |-> First, source |-> First, waits |-> {}, delivered |-> FALSE, open |-> FALSE, back |-> {}]
    /\ row = [d \in Device |-> [NoRow EXCEPT !.live = TRUE, !.paused = (d # First)]]
    /\ mail = {} /\ lease = {First}
    /\ sounding = [d \in Device |-> d = First]
    /\ starting = [d \in Device |-> "no"] /\ mine = [d \in Device |-> d = First] /\ unsaid = {}
    /\ seen = [d \in Device |-> 0] /\ told = [d \in Device |-> 0] /\ accepted = [d \in Device |-> 0]
    /\ sync = [d \in Device |-> Idle] /\ late = [d \in Device |-> Idle]
    /\ lates = 0 /\ gone = [count |-> 0, left |-> {}, byes |-> {}]

StartComing(d) == sync[d].at = "replied" /\ sync[d].start
MaySound(d) == sounding[d] \/ starting[d] # "no" \/ StartComing(d)

------------------------------------------------------------------------------
\* HANDOFF_SQL: play on `dst` what `src` has. Any device can ask: a receiver whose start failed asks for the one that was
\* stopped for it. `after` is that one asking for itself, once the move that stopped it has started nothing, or the device
\* that waits asking again before its request ends. `back` has the devices that played or were about to.
Request(dst, src, after) ==
    /\ h.seq < MaxSeq
    /\ row[dst].live /\ row[src].live
    /\ ResumeAnytime \/ unsaid \subseteq {src}
    /\ after => (h.seq > 0 /\ ~h.delivered /\ (dst = h.dest \/ (dst = src /\ src \in h.back)))
    /\ LET sound == {d \in Device \ {dst} : row[d].live /\ (~row[d].paused \/ (dst = src /\ ~after /\ d \in lease))}
           \* A device whose row is gone is waited for only when the request comes from the one that sent it the music.
           \* See Evict: a dropped device has stopped by itself.
           unanswered == {w \in h.waits : IF h.delivered THEN w = h.dest ELSE IF ~row[w].live THEN MaySound(w)
                             ELSE ~(row[w].taken /\ row[w].paused /\ row[w].fresh)}
           waits == (IF WaitsForSounding THEN sound ELSE {}) \cup (IF WaitsForSource THEN {src} \ {dst} ELSE {})
                    \cup (IF ~CarriesWaits THEN {} ELSE IF KeepsOwnStart THEN unanswered ELSE unanswered \ {dst})
       IN /\ h' = [seq |-> h.seq + 1, dest |-> dst, source |-> src, waits |-> waits,
                    delivered |-> FALSE, open |-> TRUE,
                    back |-> h.back \cup {d \in Device : MaySound(d) \/ ~row[d].paused \/ (h.seq > 0 /\ d = h.dest)}]
          /\ mail' = mail \cup (waits \ {dst})
    /\ row' = [d \in Device |-> [row[d] EXCEPT !.taken = FALSE, !.heard = FALSE]]
    /\ UNCHANGED <<lease, player, sync, late, lates, gone>>

\* Thirty seconds after the request its start can no longer go out.
Expire ==
    /\ h.open /\ ~h.delivered
    /\ h' = [h EXCEPT !.open = FALSE]
    /\ UNCHANGED <<row, mail, lease, player, sync, late, lates, gone>>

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
           accepted |-> accepted[d], heard |-> told[d]]]
    /\ mine' = [mine EXCEPT ![d] = @ /\ (sounding[d] \/ starting[d] # "no" \/ (~AsksAfterPause /\ (accepted[d] = 0 \/ accepted[d] # seen[d])))]
    /\ UNCHANGED <<api, sounding, starting, unsaid, seen, told, accepted, late, lates, gone>>

\* UPSERT_SQL: state_at is the database clock, however old the report is.
Upserted(d, report) == [row EXCEPT ![d] = [@ EXCEPT !.live = TRUE, !.kept = FALSE, !.paused = report.paused, !.fresh = row[d].took]]

\* STEP_SQL, delivered: what each device in `waits` must have shown before the start goes out. See Evict: one that has
\* been silent for 45 seconds has stopped by itself.
Silent(w) ==
    \/ row[w].kept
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
                                                          !.heard = TRUE, !.fresh = ~toMe /\ TakesOnlyAnswers,
                                                          !.newer = (toMe /\ ~yes) \/ \E bye \in gone.byes : bye[1] = d /\ h.seq > bye[2]]] ELSE row
       /\ h' = IF deliver THEN [h EXCEPT !.delivered = TRUE, !.back = {}, !.waits = IF KeepsReceiver THEN {d} ELSE {}]
               ELSE IF answers THEN [h EXCEPT !.waits = IF me.paused THEN @ \ {d} ELSE {d}]
               ELSE h
       /\ mail' = mail \ {d}

Upsert(d) ==
    /\ sync[d].at = "sent"
    /\ row' = Upserted(d, sync[d])
    /\ sync' = [sync EXCEPT ![d].at = "upserted"]
    /\ unsaid' = IF sync[d].paused THEN unsaid ELSE unsaid \ {d}
    /\ UNCHANGED <<h, mail, lease, sounding, starting, mine, seen, told, accepted, late, lates, gone>>

Step(d) ==
    /\ sync[d].at = "upserted"
    /\ Steps(d, sync[d])
    /\ sync' = [sync EXCEPT ![d] = [at |-> "replied", seq |-> h.seq, dest |-> h.dest,
                    start |-> h'.delivered /\ ~h.delivered, pause |-> d \in mail, live |-> h'.delivered \/ h.open,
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
\* apply ends: the start sounds and takes the lease, or it fails, or it was cancelled.
Finish(d) ==
    /\ starting[d] # "no"
    /\ \E plays \in BOOLEAN :
          /\ plays => starting[d] = "yes"
          /\ sounding' = [sounding EXCEPT ![d] = plays]
          /\ accepted' = [accepted EXCEPT ![d] = IF plays THEN seen[d] ELSE @]
          /\ lease' = IF plays THEN {d} ELSE lease
          /\ mine' = [mine EXCEPT ![d] = @ \/ plays]
    /\ starting' = [starting EXCEPT ![d] = "no"]
    /\ UNCHANGED <<h, row, mail, unsaid, seen, told, sync, late, lates, gone>>

Pause(d) ==
    /\ sounding[d]
    /\ sounding' = [sounding EXCEPT ![d] = FALSE] /\ unsaid' = unsaid \ {d}
    /\ UNCHANGED <<api, starting, mine, seen, told, accepted, sync, late, lates, gone>>

Settled == (h.delivered \/ ~h.open) /\ \A d \in Device : ~StartComing(d) /\ starting[d] = "no"

\* The member resumes a paused track on the device that still holds the stream and has not yielded its grant. reclaim
\* asks for no handoff then. The API dropped the row of a page that signed off, but the browser can bring that page back.
\* Unless ResumeAnytime, no move is under way then, and the next move is from this device or comes after its next report.
Resume(d) ==
    /\ ~sounding[d] /\ starting[d] = "no" /\ mine[d] /\ d \in lease /\ (row[d].live \/ d \in gone.left)
    /\ ResumeAnytime \/ (seen[d] = h.seq /\ Settled)
    /\ sounding' = [sounding EXCEPT ![d] = TRUE] /\ unsaid' = unsaid \cup {d}
    /\ UNCHANGED <<api, starting, mine, seen, told, accepted, sync, late, lates, gone>>

\* UPSERT_SQL, evicted: no sync for 45 seconds, and no sync or sign-off on its way, because the API gives each one up
\* after 15. By then a player that knew of another page has stopped by itself, because the API last answered it more than
\* 43 seconds ago. A reply that is still on its way, to a page that sleeps, is too old to count.
Evict(d) ==
    /\ gone.count < Departures /\ gone' = [gone EXCEPT !.count = @ + 1]
    /\ row[d].live
    /\ sync[d].at # "sent" /\ late[d].at = "idle" /\ \A bye \in gone.byes : bye[1] # d
    /\ StopsUnheard => ~MaySound(d)
    /\ row' = [row EXCEPT ![d] = IF h.open /\ ~h.delivered /\ (d = h.source \/ d \in h.waits)
                                 THEN [@ EXCEPT !.live = FALSE, !.kept = TRUE] ELSE NoRow]
    /\ sync' = IF DropsOldReplies THEN [sync EXCEPT ![d] = Idle] ELSE sync
    /\ UNCHANGED <<h, mail, lease, player, late, lates>>

\* REMOVE_SQL: a sign-off names the newest move that was settled on its page. A page that is back sounds only after the
\* start of a newer one, and its row shows that. `now` is what STEP_SQL answers as `heard`.
Removed(d, settled) ==
    LET now == IF h.dest # d \/ h.delivered THEN h.seq ELSE h.seq - 1
    IN IF IgnoresOldSignOffs /\ row[d].newer /\ now > settled THEN UNCHANGED <<h, row>>
       ELSE row' = [row EXCEPT ![d] = NoRow] /\ h' = [h EXCEPT !.waits = @ \ {d}]

\* leave: the page is going away, so it is silent. The browser can bring it back before its sign-off arrives.
Leave(d) ==
    /\ gone.count < Departures
    /\ row[d].live
    /\ LET left == [gone EXCEPT !.count = @ + 1, !.left = @ \cup {d}]
       IN \/ gone' = left /\ Removed(d, told[d])
          \/ LateSignOffs /\ gone' = [left EXCEPT !.byes = @ \cup {<<d, told[d]>>}] /\ UNCHANGED <<h, row>>
    /\ sounding' = [sounding EXCEPT ![d] = FALSE]
    /\ starting' = [starting EXCEPT ![d] = "no"]
    /\ sync' = [sync EXCEPT ![d] = Idle] /\ unsaid' = unsaid \ {d}
    /\ mine' = [mine EXCEPT ![d] = @ /\ ~AsksAfterLeaving]
    /\ UNCHANGED <<mail, lease, seen, told, accepted, late, lates>>

SignOff ==
    \E bye \in gone.byes : Removed(bye[1], bye[2]) /\ gone' = [gone EXCEPT !.byes = @ \ {bye}]
                            /\ UNCHANGED <<mail, lease, player, sync, late, lates>>

Next ==
    \/ \E dst, src \in Device, after \in BOOLEAN : Request(dst, src, after)
    \/ Expire \/ Lapse \/ SignOff
    \/ \E d \in Device : Send(d) \/ Upsert(d) \/ Step(d) \/ Receive(d) \/ Lose(d) \/ LateUpsert(d) \/ LateStep(d)
                         \/ Finish(d) \/ Pause(d) \/ Resume(d) \/ Evict(d) \/ Leave(d)

Others == Permutations(Device \ {First})
Spec == Init /\ [][Next]_vars

------------------------------------------------------------------------------
\* The promise: a second device never starts while another one sounds or may still start.
OneDevicePlays == \A d, e \in Device : d # e => ~(MaySound(d) /\ MaySound(e))

\* The opposite of a promise. TLC must break it, or playback never moves in the model at all.
NeverMoves == \A d \in Device \ {First} : ~sounding[d]
=============================================================================
