class Roots:
    def __init__(self, config, graph, present=None):
        self.graph = graph
        active = [root for root in config["roots"] if not root.get("retired", False)]
        self.sort_order = {root["root_id"]: root["sort_order"] for root in active}
        self.anchor_root = {
            anchor: root["root_id"] for root in active for anchor in root["anchors"]
            if present is None or anchor in present
        }
        reaches = {root["root_id"]: set() for root in active}
        anchor_reaches = {}
        self.anchors_capped = False
        for anchor, rid in self.anchor_root.items():
            visited, capped, _ = graph.reach(anchor)
            self.anchors_capped |= capped
            anchor_reaches[anchor] = {
                self.anchor_root[node] for node in visited if node in self.anchor_root
            }
            reaches[rid].update(anchor_reaches[anchor])

        closure = {}
        for rid in reaches:
            seen, pending = set(), list(reaches[rid])
            while pending:
                other = pending.pop()
                if other not in seen:
                    seen.add(other)
                    pending.extend(reaches[other])
            closure[rid] = seen
        self.narrower = {
            anchor: {other for other in broader
                     if not self.anchors_capped and other != self.anchor_root[anchor]
                     and self.anchor_root[anchor] not in closure[other]}
            for anchor, broader in anchor_reaches.items()
        }

    def resolve(self, genre_qid):
        visited, capped, cycle = self.graph.reach(genre_qid)
        candidates = {self.anchor_root[node] for node in visited if node in self.anchor_root}
        reduced = {
            broader for broader in candidates
            if not any(broader in self.narrower[anchor]
                       for anchor in visited if anchor in self.narrower)
        }
        return sorted(reduced, key=self.sort_order.__getitem__), capped or self.anchors_capped, cycle
