#!/usr/bin/env python3
"""Offline checks for the Cloudflare response parsing and threshold logic in cf_health_check.py."""

import unittest

import cf_health_check as cf


def edge(cache, status, count):
    return {"count": count, "dimensions": {"cacheStatus": cache, "edgeResponseStatus": status}}


def art_api(status, count):
    return {"value": count, "groups": [{"key": "fields.route", "value": "/v1/{catalogue}/artwork"},
                                       {"key": "fields.status_code", "value": status}]}


def worker(name, requests, errors, p50, p95):
    return {"dimensions": {"scriptName": name}, "sum": {"requests": requests, "errors": errors},
            "quantiles": {"wallTimeP50": p50, "wallTimeP95": p95}}


class CfHealthCheckTests(unittest.TestCase):
    def test_edge_hit_rate_counts_only_cacheable_statuses(self):
        edge_report = cf.parse_edge([edge("hit", 200, 6), edge("miss", 200, 2), edge("expired", 500, 2),
                                     edge("none", 200, 90), edge("dynamic", 404, 10)])
        self.assertEqual((edge_report["cacheable"], edge_report["cache_hit_rate"]), (10, 0.6))
        self.assertEqual((edge_report["5xx"], edge_report["requests"]), (2, 110))
        self.assertIsNone(cf.parse_edge([edge("none", 200, 5)])["cache_hit_rate"])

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


if __name__ == "__main__":
    unittest.main()
