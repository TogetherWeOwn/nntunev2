from dataclasses import dataclass


@dataclass(frozen=True)
class DnsRecord:

    zone_id: str
    record_id: str
    name: str
    record_type: str
    content: str
    proxied: bool
    ttl: int
    tags: tuple[str, ...]
    comment: str | None


def select_owned_record(
    receipt: DnsRecord,
    by_id: DnsRecord | None,
    by_name: tuple[DnsRecord, ...] | None,
) -> tuple[str, str] | None:
    if not (receipt.zone_id and receipt.record_id and receipt.name):
        return None
    if by_id == receipt and by_name == (receipt,):
        return receipt.zone_id, receipt.record_id
    return None
