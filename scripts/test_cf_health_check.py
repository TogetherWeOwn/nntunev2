#!/usr/bin/env python3
import unittest

import cf_health_check as cf


def edge(cache, status, count, source):
    return {"count": count, "dimensions": {"requestSource": source, "cacheStatus": cache,
                                           "edgeResponseStatus": status}}


def art_api(status, count):
    return {"value": count, "groups": [{"key": "fields.route", "value": "/v1/{catalogue}/artwork"},
                                       {"key": "fields.status_code", "value": status}]}


def worker(name, requests, errors, p50, p95):
    return {"dimensions": {"scriptName": name}, "sum": {"requests": requests, "errors": errors},
            "quantiles": {"wallTimeP50": p50, "wallTimeP95": p95}}


class CfHealthCheckTests(unittest.TestCase):
    def test_visitor_errors_and_worker_cache_lookups_are_counted_apart(self):
        visitor, lookup = "eyeball", "edgeWorkerCacheAPI"
        report = cf.parse_edge([edge("none", 200, 90, visitor), edge("none", 500, 10, visitor),
                                edge("hit", 200, 6, lookup), edge("miss", 504, 3, lookup),
                                edge("stale", 504, 1, lookup), edge("none", 204, 4, lookup)])
        self.assertEqual((report["5xx"], report["requests"]), (10, 100))
        self.assertEqual((report["cacheable"], report["cache_hit_rate"]), (10, 0.6))
        self.assertIsNone(cf.parse_edge([edge("none", 200, 5, visitor)])["cache_hit_rate"])

    def test_parses_api_art_latency_and_worker_rows(self):
        self.assertEqual(cf.parse_art_api({"calculations": [{"aggregates": [
            art_api(200, 3), art_api(500, 1), art_api(503, 1)]}]})["rate_5xx"], 0.4)
        latency = cf.parse_latency({"calculations": [
            {"calculation": "count", "aggregates": [{"value": 7}]},
            {"calculation": "median(fields.duration_ms)", "aggregates": [{"value": 200}]},
            {"calculation": "p95(fields.duration_ms)", "aggregates": [{"value": 900}]}]})
        self.assertEqual(latency, {"requests": 7, "p50_ms": 200, "p95_ms": 900})
        workers = cf.parse_workers(
            [worker("nntune-api", 10, 3, 750_000, 6_000_000)],
            [{"dimensions": {"scriptName": "nntune-api", "status": s}, "sum": {"requests": n}}
             for s, n in (("internalError", 3), ("success", 7))])
        self.assertEqual(workers["errors"], 3)
        self.assertEqual(workers["scripts"]["nntune-api"]["p50_ms"], 750)
        self.assertEqual(workers["scripts"]["nntune-api"]["statuses"], {"internalError": 3})
        self.assertEqual(workers["scripts"]["nntune-web"]["requests"], 0)

    def test_thresholds_breach_and_treat_missing_data_as_failure(self):
        report = {
            "art_edge": {"rate_5xx": 0.02, "cache_hit_rate": None},
            "art_api": {"unavailable": "HTTP 403"},
            "latency_member": {"p50_ms": None, "p95_ms": 900},
            "workers": {"errors": 0},
        }
        self.assertEqual(cf.breaches(report, {}), [])
        found = cf.breaches(report, {"max_art_5xx": 0.01, "min_art_hit_rate": 0.5, "max_p50_ms": 100,
                                     "max_p95_ms": 900, "max_worker_errors": 0})
        self.assertEqual(len(found), 3)
        self.assertTrue(found[0].startswith("max_art_5xx: art_edge.rate_5xx"))
        self.assertIn("art_api unavailable", found[1])
        self.assertIn("cache_hit_rate n/a", found[2])

    def test_malformed_outside_json_raises_unavailable_naming_field(self):
        with self.assertRaisesRegex(cf.Unavailable, "missing required field 'dimensions'"):
            cf.parse_edge([{"count": 1}])
        with self.assertRaisesRegex(cf.Unavailable, "calculations is empty"):
            cf.parse_art_api({"calculations": []})
        with self.assertRaisesRegex(cf.Unavailable, "missing required calculation 'p95'"):
            cf.parse_latency({"calculations": [
                {"calculation": "count", "aggregates": [{"value": 1}]},
                {"calculation": "median(fields.duration_ms)", "aggregates": [{"value": 10}]},
            ]})
        with self.assertRaisesRegex(cf.Unavailable, "unexpected"):
            cf.parse_workers([worker("unknown-worker", 1, 0, 1000, 2000)], [])
        workers = cf.parse_workers([worker("nntune-api", 1, 0, None, None)], [])
        self.assertIsNone(workers["scripts"]["nntune-api"]["p50_ms"])
        self.assertIsNone(workers["scripts"]["nntune-api"]["p95_ms"])
        self.assertEqual(cf.message({"errors": ["plain string error"]}), "plain string error")

    def test_render_formats_report_without_raw_json_subscripts(self) -> None:
        report: dict[str, object] = {
            "window_hours": 24,
            "generated_at": "2026-12-24T00:00:00Z",
            "art_edge": {
                "requests": 100,
                "5xx": 1,
                "rate_5xx": 0.01,
                "cache": {"hit": 8, "miss": 2},
                "cacheable": 10,
                "cache_hit_rate": 0.8,
            },
            "art_api": {"requests": 50, "5xx": 0, "rate_5xx": 0.0},
            "latency_member": {"requests": 200, "p50_ms": 42, "p95_ms": 180},
            "workers": {
                "errors": 1,
                "scripts": {
                    "nntune-api": {
                        "requests": 10,
                        "errors": 1,
                        "p50_ms": 12.0,
                        "p95_ms": 34.0,
                        "statuses": {"internalError": 1},
                    },
                },
            },
        }
        rendered = cf.render(report)
        self.assertIn("Art 5xx, edge : 1.0% (1/100)", rendered)
        self.assertIn("hit=8, miss=2", rendered)
        self.assertIn("nntune-api", rendered)
        self.assertIn("internalError=1", rendered)


if __name__ == "__main__":
    unittest.main()
