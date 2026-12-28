"""Sharing the owner's PC between agents: who may compile now, and with how much of the machine (D-563).

`t.py` and `verify.py` hold one of SLOTS places while they work and wait when all are taken, whichever checkout
they run in. At most one gate runs at a time, so a place always stays open for the edit loops. `--perf` takes
the whole machine, because its budgets hold only when nothing else runs.

A place is a lock on an open file: Windows drops it when its process ends, however it ends, so there is no stale
lock to wait out or to delete. Elsewhere than on the owner's PC nothing is held or limited.
"""
import contextlib
import ctypes
import os
import subprocess
import time

import buildenv

SLOTS = 3
THREADS_ALONE = 6     # the CPU has 6 cores and 12 threads, and somebody is using the PC
THREADS_SHARED = 4
GB_PER_JOB = 2.5      # commit to have free for each parallel compiler: our largest crates take that much
GROWING_SECONDS = 180  # how long a run counts as not yet using the memory it will
LOCK_AT = 1 << 20      # the locked byte lies past the text, which others must be able to read
LOCKS = os.path.join(buildenv.ROOMY, 'locks')
POLL_SECONDS = 0.5
QUIET_SECONDS = 2
HELD = 'CHORUS_PLACE_HELD'
_retake = None         # how the place this process holds takes its share again


class _MemoryStatus(ctypes.Structure):
    _fields_ = [('length', ctypes.c_ulong), ('load', ctypes.c_ulong)] + [
        (name, ctypes.c_ulonglong) for name in ('phys', 'phys_free', 'commit', 'commit_free', 'virt', 'virt_free', 'ext')]


def free_commit_gb():
    """What Windows can still promise to programs. This runs out before RAM does (NOTES, "out of commit")."""
    if os.name != 'nt':
        return float('inf')
    status = _MemoryStatus()
    status.length = ctypes.sizeof(status)
    if not ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(status)):
        return float('inf')
    return status.commit_free / 2**30


def threads_for(others, free_gb):
    """How many compilers or test threads a run may use, beside [others] runs, with [free_gb] of commit to have."""
    share = THREADS_SHARED if others else THREADS_ALONE
    return max(1, min(share, int(free_gb / GB_PER_JOB)))


def limits(threads, environ):
    """The variables that hold cargo, libtest, our own test pools and vitest to [threads]. A set one wins."""
    names = ('CARGO_BUILD_JOBS', 'RUST_TEST_THREADS', 'CHORUS_TEST_WORKERS', 'VITEST_MAX_WORKERS')
    return {name: str(threads) for name in names if not environ.get(name)}


def gradle_args():
    """What holds Gradle to this run's share: its workers start test and compiler processes of their own."""
    threads = os.environ.get('CARGO_BUILD_JOBS')
    return [f'--max-workers={threads}'] if threads else []


def _try_lock(path):
    """An open file with a byte that is ours, or None while another process has it."""
    import msvcrt
    held = open(path, 'a+b')
    try:
        held.seek(LOCK_AT)
        msvcrt.locking(held.fileno(), msvcrt.LK_NBLCK, 1)
        return held
    except OSError:
        held.close()
        return None


class _Queue:
    """Waiting, said once and only when it takes a while, so that a queue does not look like a hang."""

    def __init__(self):
        self.since, self.said = time.monotonic(), False

    def wait(self, take, what):
        """What [take] gives, tried until it gives something."""
        while (held := take()) is None:
            if not self.said and time.monotonic() - self.since > QUIET_SECONDS:
                self.said = True
                print(f'waiting for {what} (other checkouts are building; this is normal)', flush=True)
            time.sleep(POLL_SECONDS)
        return held


def take_share():
    """Take this run's threads again, from what is free now. For the start of a heavy stage: a cold run that began
    in a short squeeze kept its 2 compilers for 80 minutes. Nothing where no place is held, or where it is `alone`."""
    return _retake() if _retake else None


@contextlib.contextmanager
def place(gate=False, alone=False, folder=LOCKS):
    """Hold a place on the machine and set this process's limits. [gate]: one at a time. [alone]: all of it."""
    # what a holder starts is inside its place already: a second one would wait for the first for ever
    if os.name != 'nt' or os.environ.get(HELD) or not os.path.isdir(os.path.dirname(folder)):
        yield None
        return
    os.makedirs(folder, exist_ok=True)
    slots = [os.path.join(folder, f'slot-{n}.lock') for n in range(SLOTS)]
    held, mine, queue, family = [], None, _Queue(), _Family()
    before = dict(os.environ)
    global _retake

    def share():
        others = _claims([slot for slot in slots if not mine or slot != mine.name]) if not alone else []
        soon = sum(threads for threads, age in others if age < GROWING_SECONDS)
        threads = threads_for(len(others), free_commit_gb() - soon * GB_PER_JOB)
        if mine:
            mine.truncate(0)
            mine.write(f'{threads} {time.time():.0f}'.encode())
            mine.flush()
        return threads

    def share_again():
        # not at the door: a run that waits for our slot may hold it, and would wait for us as we wait for it
        threads = share()
        os.environ.update(limits(threads, before))
        return threads

    try:
        if gate or alone:
            held.append(queue.wait(lambda: _try_lock(os.path.join(folder, 'gate.lock')), 'the other gate'))
        # Whoever waits for a slot holds the door, so a run that needs them all is not overtaken for ever.
        door = queue.wait(lambda: _try_lock(os.path.join(folder, 'door.lock')), 'a place')
        try:
            if alone:
                for slot in slots:
                    held.append(queue.wait(lambda: _try_lock(slot), 'the whole machine'))
            else:
                mine = queue.wait(lambda: next((lock for slot in slots if (lock := _try_lock(slot))), None), 'a place')
                held.append(mine)
            # still at the door, so that two runs cannot both count the same memory as theirs
            threads = share()
        finally:
            door.close()
        if queue.said:
            print(f'waited {time.monotonic() - queue.since:.0f}s for the machine', flush=True)
        os.environ[HELD] = '1'
        wanted = limits(threads, os.environ)
        if alone:  # a budget is measured with the settings it was set under: only the compilers are held back
            wanted = {name: value for name, value in wanted.items() if name == 'CARGO_BUILD_JOBS'}
        else:
            _below_normal()
            _retake = share_again
        os.environ.update(wanted)
        yield threads
    finally:
        _retake = None
        family.release()
        for lock in held:
            lock.close()
        for name in (HELD, *limits(1, {})):
            if name in before:
                os.environ[name] = before[name]
            else:
                os.environ.pop(name, None)


def _claims(slots):
    """What the runs in [slots] took: `(threads, seconds since)` for each slot that is held."""
    claims = []
    for slot in slots:
        lock = _try_lock(slot)
        if lock:
            lock.close()
            continue
        try:
            with open(slot, encoding='utf-8') as f:
                threads, since = map(int, f.read().split())
        except (OSError, ValueError):  # taken a moment ago, or by another version of this file
            threads, since = THREADS_SHARED, time.time()
        claims.append((threads, time.time() - since))
    return claims


class _JobLimits(ctypes.Structure):
    """JOBOBJECT_EXTENDED_LIMIT_INFORMATION; only `flags` is used."""
    _fields_ = [('times', ctypes.c_int64 * 2), ('flags', ctypes.c_uint32), ('sizes', ctypes.c_size_t * 2),
                ('processes', ctypes.c_uint32), ('affinity', ctypes.c_size_t), ('classes', ctypes.c_uint32 * 2),
                ('io', ctypes.c_uint64 * 6), ('memory', ctypes.c_size_t * 4)]


class _Family:
    """Ends what this process started if it is killed. An agent's tool that times out kills only the script: its
    cargo went on compiling for minutes without a place, holding the build folder's lock against the next run."""
    KILL_ON_CLOSE, BREAKAWAY_OK, EXTENDED_LIMITS = 0x2000, 0x800, 9

    def __init__(self):
        self.kernel = ctypes.WinDLL('kernel32', use_last_error=True)
        self.kernel.CreateJobObjectW.restype = ctypes.c_void_p
        self.kernel.GetCurrentProcess.restype = ctypes.c_void_p
        self.job = ctypes.c_void_p(self.kernel.CreateJobObjectW(None, None))
        self._set(self.KILL_ON_CLOSE | self.BREAKAWAY_OK)
        self.kernel.AssignProcessToJobObject(self.job, ctypes.c_void_p(self.kernel.GetCurrentProcess()))

    def _set(self, flags):
        limits = _JobLimits(flags=flags)
        if not self.kernel.SetInformationJobObject(self.job, self.EXTENDED_LIMITS, ctypes.byref(limits), ctypes.sizeof(limits)):
            raise ctypes.WinError(ctypes.get_last_error())

    def release(self):
        """A run that ends by itself leaves its daemons (Gradle's, the compile cache's) for the next one."""
        self._set(self.BREAKAWAY_OK)
        self.kernel.CloseHandle(self.job)


def _below_normal():
    """What this process starts yields to whatever the owner is doing: children inherit the priority class."""
    kernel = ctypes.windll.kernel32
    kernel.GetCurrentProcess.restype = ctypes.c_void_p
    kernel.SetPriorityClass(ctypes.c_void_p(kernel.GetCurrentProcess()), subprocess.BELOW_NORMAL_PRIORITY_CLASS)
