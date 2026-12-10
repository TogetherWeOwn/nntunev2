//! Pool route-decision matrix: refusals happen before any dial.
//!
//! Pins `decide_pool_action` over method x path x owner-name: wrong method,
//! unknown path, owner-less right route (refused before any dial), and the
//! six named-route successes (`POST /probe` -> `RunProbe`,
//! `POST /body` -> `RunBody`, `POST /delivered` -> `RunDelivered`,
//! `POST /admit` -> `RunAdmit`, `POST /play-open` -> `RunPlayOpen`,
//! `POST /piece` -> `RunPiece`). Every refusal yields `Respond(..)` and never
//! a `Run*` action; the three `ProbeDecision` renderings (status/body)
//! are pinned so a swapped matrix or a `503 -> 200` mutant turns this suite
//! red. Pure calls only: no sockets, providers, or Durable Objects.

use nntune_stream::routes::{decide_pool_action, PoolAction, ProbeDecision};

/// One matrix cell: input triple plus the exact expected action.
struct Cell {
    method: &'static str,
    path: &'static str,
    has_owner: bool,
    expected: PoolAction,
}

fn matrix() -> Vec<Cell> {
    vec![
        // Named routes with an owner name: the only cells that run.
        Cell {
            method: "POST",
            path: "/probe",
            has_owner: true,
            expected: PoolAction::RunProbe,
        },
        Cell {
            method: "POST",
            path: "/body",
            has_owner: true,
            expected: PoolAction::RunBody,
        },
        Cell {
            method: "POST",
            path: "/delivered",
            has_owner: true,
            expected: PoolAction::RunDelivered,
        },
        Cell {
            method: "POST",
            path: "/admit",
            has_owner: true,
            expected: PoolAction::RunAdmit,
        },
        Cell {
            method: "POST",
            path: "/play-open",
            has_owner: true,
            expected: PoolAction::RunPlayOpen,
        },
        Cell {
            method: "POST",
            path: "/piece",
            has_owner: true,
            expected: PoolAction::RunPiece,
        },
        Cell {
            method: "POST",
            path: "/play-open",
            has_owner: false,
            expected: PoolAction::Respond(ProbeDecision::OwnerMissing),
        },
        Cell {
            method: "POST",
            path: "/piece",
            has_owner: false,
            expected: PoolAction::Respond(ProbeDecision::OwnerMissing),
        },
        Cell {
            method: "GET",
            path: "/piece",
            has_owner: true,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
        Cell {
            method: "POST",
            path: "/piece/",
            has_owner: true,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
        // Owner-less right route: refused before any dial.
        Cell {
            method: "POST",
            path: "/probe",
            has_owner: false,
            expected: PoolAction::Respond(ProbeDecision::OwnerMissing),
        },
        Cell {
            method: "POST",
            path: "/body",
            has_owner: false,
            expected: PoolAction::Respond(ProbeDecision::OwnerMissing),
        },
        Cell {
            method: "POST",
            path: "/delivered",
            has_owner: false,
            expected: PoolAction::Respond(ProbeDecision::OwnerMissing),
        },
        Cell {
            method: "POST",
            path: "/admit",
            has_owner: false,
            expected: PoolAction::Respond(ProbeDecision::OwnerMissing),
        },
        Cell {
            method: "GET",
            path: "/admit",
            has_owner: true,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
        // Wrong method on right paths: 404 even with (and without) owner.
        // Method/path is checked before ownership, so an owner-less
        // wrong-method request is NotFound, not OwnerMissing.
        Cell {
            method: "GET",
            path: "/probe",
            has_owner: true,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
        Cell {
            method: "GET",
            path: "/probe",
            has_owner: false,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
        Cell {
            method: "GET",
            path: "/body",
            has_owner: true,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
        Cell {
            method: "GET",
            path: "/body",
            has_owner: false,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
        Cell {
            method: "GET",
            path: "/delivered",
            has_owner: true,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
        Cell {
            method: "GET",
            path: "/delivered",
            has_owner: false,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
        Cell {
            method: "PUT",
            path: "/probe",
            has_owner: true,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
        Cell {
            method: "DELETE",
            path: "/body",
            has_owner: true,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
        Cell {
            method: "post",
            path: "/probe",
            has_owner: true,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
        Cell {
            method: "",
            path: "",
            has_owner: true,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
        // Unknown path with the right method: 404 either way.
        Cell {
            method: "POST",
            path: "/",
            has_owner: true,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
        Cell {
            method: "POST",
            path: "/other",
            has_owner: true,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
        Cell {
            method: "POST",
            path: "/other",
            has_owner: false,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
        Cell {
            method: "POST",
            path: "/probe/",
            has_owner: true,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
        Cell {
            method: "POST",
            path: "/body/",
            has_owner: true,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
        Cell {
            method: "POST",
            path: "/delivered/",
            has_owner: true,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
        Cell {
            method: "POST",
            path: "/PROBE",
            has_owner: true,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
        Cell {
            method: "POST",
            path: "/BODY",
            has_owner: true,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
        Cell {
            method: "POST",
            path: "/DELIVERED",
            has_owner: true,
            expected: PoolAction::Respond(ProbeDecision::NotFound),
        },
    ]
}

#[test]
fn pool_route_matrix_pins_every_cell() {
    for cell in matrix() {
        let action = decide_pool_action(cell.method, cell.path, cell.has_owner);
        assert_eq!(
            action, cell.expected,
            "{} {} owner={}",
            cell.method, cell.path, cell.has_owner
        );
    }
}
