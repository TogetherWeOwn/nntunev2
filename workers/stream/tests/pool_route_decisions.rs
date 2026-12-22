use nntune_stream::routes::{decide_pool_action, PoolAction, ProbeDecision};

struct Cell {
    method: &'static str,
    path: &'static str,
    has_owner: bool,
    expected: PoolAction,
}

fn matrix() -> Vec<Cell> {
    vec![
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
