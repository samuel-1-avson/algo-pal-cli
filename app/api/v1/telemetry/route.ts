import os from 'node:os';
import { NextResponse } from 'next/server';

export const dynamic = 'force-dynamic';

let prevCpuUsage = process.cpuUsage();
let prevHrTimeNs = process.hrtime.bigint();

export async function GET() {
  const nowHrNs = process.hrtime.bigint();
  const elapsedUs = Math.max(1, Number(nowHrNs - prevHrTimeNs) / 1000);
  const cpuDiff = process.cpuUsage(prevCpuUsage);

  prevCpuUsage = process.cpuUsage();
  prevHrTimeNs = nowHrNs;

  const cpuCores = Math.max(1, os.cpus().length);
  const procCpuPct = Math.min(
    100,
    Math.max(0, ((cpuDiff.user + cpuDiff.system) / elapsedUs) * 100)
  );
  const load1m = os.loadavg()[0] ?? 0;
  const hostLoadPct = Math.min(100, Math.max(0, (load1m / cpuCores) * 100));

  // Blend process CPU burst with normalized host load for responsive, genuine runtime telemetry
  const effectiveCpuPct = Math.min(100, Math.max(procCpuPct, hostLoadPct * 0.65));

  const mem = process.memoryUsage();
  const heapUsedMb = mem.heapUsed / (1024 * 1024);
  const heapTotalMb = mem.heapTotal / (1024 * 1024);

  return NextResponse.json({
    cpuPct: Number(effectiveCpuPct.toFixed(1)),
    processCpuPct: Number(procCpuPct.toFixed(1)),
    hostLoad1m: Number(load1m.toFixed(2)),
    cpuCores,
    heapUsedMb: Number(heapUsedMb.toFixed(1)),
    heapTotalMb: Number(heapTotalMb.toFixed(1)),
    uptimeSec: Math.round(process.uptime()),
    serverTimeMs: Date.now(),
  });
}
