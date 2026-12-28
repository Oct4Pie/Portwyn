"""Collect Mac counters for queue_shapes, then validate and summarize repeated trials."""

import argparse
import csv
import ctypes
import gzip
import json
import math
from pathlib import Path
import plistlib
import re
from statistics import median
import struct
import subprocess
import sys
import time

# calls, rounds, lists, submissions, completion waits
COMPUTE = {
    "compute": (32, 1, 1, 1, 1),
    "compute-heavy": (32, 256, 1, 1, 1),
    "compute-batch": (32, 1, 32, 1, 1),
    "compute-four": (32, 1, 32, 4, 1),
    "compute-split": (32, 1, 32, 32, 1),
    "compute-stream": (32, 1, 32, 32, 1),
    "compute-drain": (32, 1, 32, 32, 32),
}
DRAW = {
    "draw-full": (1, 1, 1, 1, 1),
    "draw-rows": (32, 1, 1, 1, 1),
    "draw-switch": (32, 1, 1, 1, 1),
    "draw-batch": (32, 1, 32, 1, 1),
    "draw-four": (32, 1, 32, 4, 1),
    "draw-split": (32, 1, 32, 32, 1),
}
ROUTES = {
    "vk-handoff": "vulkan",
    "vk-fences-handoff": "vulkan",
    "portwyn-vk-fences-handoff": "vulkan",
    "portwyn-vk-handoff": "vulkan",
    "portwyn-handoff": "dx12",
    "cx-handoff": "dx12",
    "portwyn-phases": "dx12",
    "cx-phases": "dx12",
    "metal-phases": "metal",
    "metal-concurrent-phases": "metal",
    "cx-tables": "dx12",
    "portwyn-tables": "dx12",
    "metal-tables": "metal",
    "metal-concurrent-tables": "metal",
    "metal-bindings": "metal",
    "metal-mix": "metal",
    "vk-mix": "vulkan",
    "portwyn-vk-mix": "vulkan",
    "portwyn-mix": "dx12",
    "cx-mix": "dx12",
    "cx-addresses": "dx12",
    "portwyn-addresses": "dx12",
    "cx-roots": "dx12",
    "portwyn-roots": "dx12",
    "vk-bindings": "vulkan",
    "portwyn-vk-bindings": "vulkan",
    "portwyn-bindings": "dx12",
    "cx-bindings": "dx12",
    "metal-scale": "metal",
    "vk-scale": "vulkan",
    "portwyn-vk-scale": "vulkan",
    "portwyn-scale": "dx12",
    "cx-scale": "dx12",
    "portwyn": "dx12",
    "cx": "dx12",
    "metal": "metal",
    "vk": "vulkan",
    "vk-pack": "vulkan",
    "portwyn-pack": "vulkan",
    "portwyn-bundles": "dx12",
    "cx-bundles": "dx12",
}


def matrix(route):
    if route.endswith("-fences-handoff"):
        return {
            prefix + suffix: (calls, int(bool(calls)), 1, submits, 1)
            for prefix, calls in (("empty", 0), ("work", 32))
            for suffix, submits in (("-single", 2), ("-extra", 3), ("-pair", 3))
        }
    if route.endswith("-handoff"):
        cases = {"host": (0, 0, 0, 0, 1), "signal": (0, 0, 0, 1, 1)}
        for prefix, calls, rounds in (("empty", 0, 0), ("work", 32, 1)):
            cases[prefix] = (calls, rounds, 1, 1, 1)
            cases[prefix + "-batch"] = (calls, rounds, 8, 1, 1)
            cases[prefix + "-split"] = (calls, rounds, 8, 8, 1)
            cases[prefix + "-drain"] = (calls, rounds, 8, 8, 8)
        if ROUTES[route] == "vulkan":
            cases["empty-signals"] = cases["empty-split"]
            cases["work-signals"] = cases["work-split"]
            cases["empty-fence"] = cases["empty"]
            cases["work-fence"] = cases["work"]
        return cases
    if route.endswith("-phases"):
        cases = {
            "signal": (0, 0, 0, 0, 1),
            "empty": (0, 0, 1, 1, 1),
            "replay-1": (256, 1, 1, 1, 1),
            "replay-256": (256, 1, 1, 1, 1),
            "fresh-1": (256, 1, 1, 1, 1),
            "fresh-256": (256, 1, 1, 1, 1),
            "record-1": (256, 1, 1, 0, 0),
            "record-256": (256, 1, 1, 0, 0),
        }
        if route.startswith("metal"):
            return {k: v for k, v in cases.items() if k.startswith(("record-", "fresh-"))}
        return cases
    if route.endswith("-tables"):
        return dict.fromkeys(("table-1", "table-64", "table-256"), (256, 1, 1, 1, 1))
    if route.endswith("-roots"):
        return dict.fromkeys(
            ("static", "rewrite", "rotate", "resend", "switch", "spread"),
            (5076, 1, 1, 1, 1),
        )
    if route.endswith("-addresses"):
        return dict.fromkeys(("created", "first-use", "always"), (5076, 1, 1, 1, 1))
    if route.endswith("-mix"):
        return dict.fromkeys(
            ("stable", "push", "even", "even-push", "cluster", "cluster-push"),
            (5076, 1, 1, 1, 1),
        )
    if route.endswith("-bindings"):
        return dict.fromkeys(
            (
                "stable",
                "bind-only",
                "rewrite-only",
                "rebind",
                "push-16",
                "push",
                "bind-push",
                "switch",
                "switch-push",
            ),
            (5000, 1, 1, 1, 1),
        )
    if route.endswith("-scale"):
        return {
            **{f"draw-{n}": (n, 1, 1, 1, 1) for n in (1, 100, 1000, 5000, 10000)},
            **{
                name: (5000, 1, 1, 1, 1)
                for name in ("rebind", "push", "switch-16", "switch", "switch-push")
            },
        }
    if route.endswith("-bundles"):
        return {
            "compute": COMPUTE["compute"],
            "compute-batch": COMPUTE["compute-batch"],
            "compute-bundles": COMPUTE["compute-batch"],
            "draw-rows": DRAW["draw-rows"],
            "draw-batch": DRAW["draw-batch"],
            "draw-bundles": DRAW["draw-batch"],
        }
    if route in ("vk-pack", "portwyn-pack"):
        return {
            "compute": COMPUTE["compute"],
            "compute-batch": COMPUTE["compute-batch"],
            "compute-secondary": COMPUTE["compute-batch"],
            "draw-inline": DRAW["draw-rows"],
            "draw-batch": DRAW["draw-batch"],
            "draw-passes": DRAW["draw-rows"],
            "draw-secondary": DRAW["draw-batch"],
            "draw-fused": DRAW["draw-batch"],
        }
    return COMPUTE if route == "vk" else {**COMPUTE, **DRAW}


def planned(route):
    names = list(matrix(route))
    mid = len(names) // 2
    return names + names[::-1] + names[mid:] + names[:mid]


def process_matches(route, path, bundle):
    name = re.split(r"[/\\]", path)[-1]
    if route.startswith("portwyn"):
        return path.startswith(bundle + "/Contents/MacOS/") and name in (
            "portwyn-vmm",
            "virgl_render_server",
        )
    if route.startswith("cx"):
        return name in (
            "QueueShapes.exe",
            "QueueScale.exe",
            "QueueBindings.exe",
            "QueueMix.exe",
            "QueueMixAddresses.exe",
            "QueueMixRoots.exe",
            "QueueTables.exe",
            "QueueHandoff.exe",
            "QueueBundles.exe",
            "CrossOver",
            "wineserver",
            "winewrapper.exe",
            "services.exe",
            "winedevice.exe",
            "explorer.exe",
            "plugplay.exe",
            "rpcss.exe",
            "svchost.exe",
            "wineboot.exe",
            "conhost.exe",
        )
    return name == "shapes-" + route.replace("-phases", "-tables")


def process_usage(lib, pid, ratio, work):
    data = ctypes.create_string_buffer(2048)
    if lib.proc_pid_rusage(int(pid), 6, ctypes.byref(data)):
        raise RuntimeError(f"cannot read pid {pid}")
    user, system = struct.unpack_from("=QQ", data, 16)
    if work is not None:
        # Darwin rusage_info_v6, after the UUID. Capture CPU and work together.
        u = struct.unpack_from("=16x42Q", data)
        work[pid] = [u[8], user + system, u[36] + u[37], u[29], u[30], u[40]]
    return (user + system) * ratio / 1000


def sample(route, bundle, work=None, *, closing=None, audit=None):
    lib = ctypes.CDLL(None)
    units = (ctypes.c_uint32 * 2)()
    lib.mach_timebase_info(ctypes.byref(units))
    ratio = units[0] / units[1]
    # The guest polls the shared directory until we acknowledge the marker.
    # Keep both slow subprocesses outside the CPU interval, but still check
    # identities and priorities at the second boundary.
    if closing is not None:
        early = {pid: process_usage(lib, pid, ratio, work) for pid in closing}
        stopped = time.monotonic()
    gpu = {}
    clients = subprocess.check_output(["ioreg", "-a", "-r", "-c", "AGXDeviceUserClient", "-d", "1"])
    for client in plistlib.loads(clients):
        match = re.match(r"pid (\d+), ", client.get("IOUserClientCreator", ""))
        if match:
            pid = match[1]
            gpu[pid] = gpu.get(pid, 0) + sum(
                v.get("accumulatedGPUTime", 0) for v in client.get("AppUsage", [])
            )
    processes = {}
    lines = subprocess.check_output(["ps", "-axo", "pid=,nice=,comm="], text=True)
    for line in lines.splitlines():
        fields = line.split(None, 2)
        if len(fields) != 3 or not process_matches(route, fields[2], bundle):
            continue
        pid, nice, path = fields
        if closing is not None and pid not in closing:
            raise ValueError("process set changed during block")
        processes[pid] = [
            re.split(r"[/\\]", path)[-1],
            int(nice),
            early[pid] if closing is not None else process_usage(lib, pid, ratio, work),
            gpu.get(pid, 0) / 1000,
        ]
    if closing is not None:
        if processes.keys() != closing.keys():
            raise ValueError("process set changed during block")
        if audit is not None:
            late = {pid: process_usage(lib, pid, ratio, None) for pid in closing}
            audit.append([time.monotonic(), late])
        return [stopped, processes]
    return [time.monotonic(), processes]


def collect(route, root, bundle, *, on_sample=None):
    if route.startswith("portwyn") and not bundle:
        raise ValueError("Portwyn requires --bundle pointing to the .app")
    if not root.is_dir() or any(root.glob("queue-*.ack")) or (root / "counters.json").exists():
        raise ValueError("Use a new working directory")
    samples, work, audit = [], [], []
    for i in range(2 * len(planned(route))):
        deadline = time.monotonic() + 100
        while not (root / f"queue-{i}.ready").exists():
            if time.monotonic() > deadline:
                raise TimeoutError(f"missing ready marker {i}")
            time.sleep(0.002)
        work.append({})
        samples.append(
            sample(
                route,
                str(bundle.resolve()) if bundle else "",
                work[-1],
                closing=samples[-1][1] if i % 2 else None,
                audit=audit if route.endswith("-handoff") else None,
            )
        )
        if on_sample:
            on_sample(samples[-1])
        (root / f"queue-{i}.ack").touch(exist_ok=False)
    (root / "counters.json").write_text(
        json.dumps(
            dict(
                route=route, samples=samples, work=work, cpu_window="inside-markers", late_cpu=audit
            )
        )
        + "\n"
    )


def per_trial(before, after, route, count, expected_nice=5, *, scenario=None):
    control = (
        route.endswith("-handoff") and scenario in matrix(route) and not matrix(route)[scenario][0]
    )
    no_dispatch = route.endswith("-phases") and scenario in (
        "signal",
        "empty",
        "record-1",
        "record-256",
    )
    if route.startswith("portwyn"):
        route = "portwyn"
    start, left = before
    end, right = after
    if not (start < end and left.keys() == right.keys()):
        raise ValueError("process set or clock changed")
    main = {
        "portwyn": "portwyn-vmm",
        "cx": "QueueShapes.exe",
        "cx-scale": "QueueScale.exe",
        "cx-bindings": "QueueBindings.exe",
        "cx-mix": "QueueMix.exe",
        "cx-addresses": "QueueMixAddresses.exe",
        "cx-roots": "QueueMixRoots.exe",
        "vk-mix": "shapes-vk-mix",
        "metal-mix": "shapes-metal-mix",
        "cx-tables": "QueueTables.exe",
        "cx-phases": "QueueTables.exe",
        "cx-handoff": "QueueHandoff.exe",
        "vk-handoff": "shapes-vk-handoff",
        "vk-fences-handoff": "shapes-vk-fences-handoff",
        "metal-tables": "shapes-metal-tables",
        "metal-concurrent-tables": "shapes-metal-concurrent-tables",
        "metal-phases": "shapes-metal-tables",
        "metal-concurrent-phases": "shapes-metal-concurrent-tables",
        "vk-bindings": "shapes-vk-bindings",
        "metal-bindings": "shapes-metal-bindings",
        "vk-scale": "shapes-vk-scale",
        "metal-scale": "shapes-metal-scale",
        "cx-bundles": "QueueBundles.exe",
        "vk": "shapes-vk",
        "vk-pack": "shapes-vk-pack",
        "metal": "shapes-metal",
    }[route]
    if sum(row[0] == main for row in left.values()) != 1:
        raise ValueError("missing or ambiguous benchmark process")
    if route == "portwyn" and not any(row[0] == "virgl_render_server" for row in left.values()):
        raise ValueError("missing renderer process")
    cpu = gpu = renderer = 0
    for pid, (name, nice, c, g) in left.items():
        other, priority, c1, g1 = right[pid]
        if (name, nice) != (other, priority) or (name == main and nice != expected_nice):
            raise ValueError("process identity or priority changed")
        if not all(map(math.isfinite, (c, g, c1, g1))) or not (0 <= c <= c1 and 0 <= g <= g1):
            raise ValueError("invalid or reset process counters")
        cpu += c1 - c
        gpu += g1 - g
        if name == "virgl_render_server":
            renderer += c1 - c
    if cpu <= 0 or (
        not (no_dispatch or control) and (gpu <= 0 or (route == "portwyn" and renderer <= 0))
    ):
        raise ValueError("missing CPU, GPU or renderer activity")
    return cpu / count, gpu / count, renderer / count


def work_per_trial(before, after, baseline, left, right, count, *, idle_signal=False):
    """Use CPU's process set and keep the VMM and renderer rates separate."""
    processes = before[1]
    if any(s.keys() != processes.keys() for s in (baseline, left, right, after[1])):
        raise ValueError("work counters do not match timed processes")
    totals = {"": [0] * 6}
    for pid, (name, _, cpu, _) in processes.items():
        a, b = left[pid], right[pid]
        if any(
            len(row) != 6 or any(type(v) is not int or v < 0 for v in row)
            for row in (baseline[pid], a, b)
        ):
            raise ValueError("invalid work counters")
        if not a[0] or a[0] != b[0] or a[0] != baseline[pid][0]:
            raise ValueError("benchmark process restarted")
        delta = [y - x for x, y in zip(a[1:], b[1:])]
        if min(delta) < 0 or delta[1] > delta[0]:
            raise ValueError("invalid or reset work counters")
        values = [after[1][pid][2] - cpu, *delta]
        prefixes = [""]
        if name == "virgl_render_server":
            prefixes.append("renderer_")
        if name == "portwyn-vmm":
            prefixes.append("vmm_")
        for prefix in prefixes:
            group = totals.setdefault(prefix, [0] * 6)
            for i, value in enumerate(values):
                group[i] += value
    result = {}
    for prefix, (us, ticks, performance, instructions, cycles, energy) in totals.items():
        if idle_signal and prefix == "renderer_" and not any(totals[prefix]):
            # A queue signal can complete entirely inside the guest.
            result["renderer_minst"] = result["renderer_mcycles"] = 0
            continue
        if min(us, ticks, instructions, cycles) <= 0:
            raise ValueError("missing CPU time, instructions or cycles")
        result[prefix + "minst"] = instructions / count / 1e6
        result[prefix + "mcycles"] = cycles / count / 1e6
        result[prefix + "cycles_per_cpu_ns"] = cycles / (us * 1000)
        result[prefix + "p_core_pct"] = 100 * performance / ticks
        # Process energy estimates exclude the rest of the system. Some hosts
        # don't provide this counter. Don't turn missing data into zero joules.
        result[prefix + "process_mj"] = energy / count / 1e6 if energy else None
    return result


def summarize(root, count, expected_nice=5, include_work=False):
    meta = json.loads((root / "counters.json").read_text())
    route, samples = meta["route"], meta["samples"]
    order = planned(route)
    if count < 1 or len(samples) != 2 * len(order):
        raise ValueError("wrong sample count")
    timings = {name: [] for name in matrix(route)}
    stats = {name: [] for name in timings}
    work = meta.get("work", [])
    if include_work and len(work) != len(samples):
        raise ValueError("missing work samples, rerun collect")
    work_stats = {name: [] for name in timings}
    path = root / "output.csv"
    stream = open(path, "rt") if path.exists() else gzip.open(root / "output.csv.gz", "rt")
    with stream:
        reader = csv.reader(stream)
        if (
            next(reader, [])
            != (
                "api block pass scenario trial calls rounds lists submits waits "
                "record_us submit_us wait_us total_us"
            ).split()
        ):
            raise ValueError("unexpected trial format")
        for block, name in enumerate(order):
            values = []
            for i in range(count):
                row = next(reader, [])
                warmups = 0 if route.endswith(("-phases", "-handoff")) else 5 * len(timings)
                seed = warmups + block * count + i + 1
                expected = (
                    ROUTES[route],
                    block,
                    block // len(timings),
                    name,
                    seed,
                    *matrix(route)[name],
                )
                if len(row) != 14 or row[:10] != list(map(str, expected)):
                    raise ValueError(f"unexpected trial {seed} in block {block}")
                phases = tuple(map(float, row[10:]))
                if route.endswith("-handoff") and phases[0]:
                    raise ValueError("queue handoff included command recording")
                if route.endswith("-phases"):
                    if name.startswith("record-") and any(phases[1:3]):
                        raise ValueError("record-only trial included submission or wait time")
                    if not name.startswith(("record-", "fresh-")) and phases[0]:
                        raise ValueError("pre-recorded trial included recording time")
                if (
                    not all(math.isfinite(v) and v >= 0 for v in phases)
                    or abs(sum(phases[:3]) - phases[3]) > 0.0021
                    or (phases[3] == 0 and name != "host")
                ):
                    raise ValueError(f"inconsistent timing for trial {seed}")
                values.append(phases)
            before, after = samples[2 * block : 2 * block + 2]
            if before[1].keys() != samples[0][1].keys():
                raise ValueError("benchmark process set changed between blocks")
            if block and before[0] <= samples[2 * block - 1][0]:
                raise ValueError("out of order counter samples")
            counters = per_trial(before, after, route, count, expected_nice, scenario=name)
            if include_work:
                left, right = work[2 * block : 2 * block + 2]
                work_stats[name].append(
                    work_per_trial(
                        before,
                        after,
                        work[0],
                        left,
                        right,
                        count,
                        idle_signal=(route == "portwyn-phases" and name == "signal")
                        or (route == "portwyn-handoff" and name in ("host", "signal")),
                    )
                )
            stats[name].append((median(v[3] for v in values), *counters))
            timings[name].extend(values)
        if next(reader, None) is not None:
            raise ValueError("extra trials")
    for name, values in timings.items():
        record, submit, wait, total = zip(*values)
        ordered = sorted(total)
        passes, cpu, gpu, renderer = zip(*stats[name])
        result = dict(
            run=root.name,
            route=route,
            scenario=name,
            trials=len(total),
            median_us=median(total),
            p95_us=ordered[math.ceil(0.95 * len(total)) - 1],
            p99_us=ordered[math.ceil(0.99 * len(total)) - 1],
            min_pass_us=min(passes),
            max_pass_us=max(passes),
            record_us=median(record),
            submit_us=median(submit),
            wait_us=median(wait),
            cpu_us=median(cpu),
            gpu_us=median(gpu),
        )
        result["vmm_us"] = (
            median(c - r for c, r in zip(cpu, renderer)) if route.startswith("portwyn") else ""
        )
        result["renderer_us"] = median(renderer) if route.startswith("portwyn") else ""
        if include_work:
            passes = work_stats[name]
            for prefix in ("", "vmm_", "renderer_"):
                for field in ("minst", "mcycles", "cycles_per_cpu_ns", "p_core_pct", "process_mj"):
                    key = prefix + field
                    rates = [p.get(key) for p in passes]
                    result[key] = "" if None in rates else median(rates)
                rates = [p.get(prefix + "cycles_per_cpu_ns") for p in passes]
                result[prefix + "min_cycles_per_cpu_ns"] = "" if None in rates else min(rates)
                result[prefix + "max_cycles_per_cpu_ns"] = "" if None in rates else max(rates)
        yield {k: round(v, 3) if isinstance(v, float) else v for k, v in result.items()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="action", required=True)
    watch = sub.add_parser("collect")
    watch.add_argument("route", choices=ROUTES)
    watch.add_argument("root", type=Path)
    watch.add_argument("--bundle", type=Path)
    report = sub.add_parser("summarize")
    report.add_argument("roots", type=Path, nargs="+")
    report.add_argument("--count", type=int, default=800, help="trials per block")
    report.add_argument("--nice", type=int, default=5, help="required benchmark priority")
    report.add_argument(
        "--work", action="store_true", help="include process work, core mix and CPU cycle rates"
    )
    args = parser.parse_args()
    if args.action == "collect":
        collect(args.route, args.root, args.bundle)
    else:
        rows = [
            row for root in args.roots for row in summarize(root, args.count, args.nice, args.work)
        ]
        writer = csv.DictWriter(sys.stdout, fieldnames=rows[0], lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)


if __name__ == "__main__":
    main()
