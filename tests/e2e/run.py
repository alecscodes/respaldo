#!/usr/bin/env python3
"""End-to-end scenarios on the real programs. Linux only, run as root: sudo tests/e2e/run.py [scenario...]

Root is only needed to prepare the test: a small disk, a memory limit and a separate user. Respaldo
itself always runs as that user. Every scenario ends with an official `restic check --read-data`.
"""
import hashlib, http.client, json, os, random, shutil, signal, stat, subprocess, sys, time

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
BIN = os.environ.get('RESPALDO_BIN', ROOT + '/target/x86_64-unknown-linux-musl/release')
BASE = os.environ.get('RESPALDO_WORK', '/tmp/respaldo-e2e')
MB = 1 << 20
USER = 1500


class Bench:
    """One vault and the machines that use it, in a folder of their own."""

    def __init__(self, name, port, disk_mb=None):
        self.name, self.port, self.failed = name, port, 0
        self.dir = f'{BASE}/{name}'
        self.home, self.srv = self.dir + '/home', self.dir + '/srv'
        self.vault = None
        self.cleanup()
        os.makedirs(self.home), os.makedirs(self.srv)
        os.chmod(BASE, 0o755)
        # The test user may not be allowed into the folder of the project.
        self.bin = self.dir + '/bin'
        os.makedirs(self.bin)
        for program in (BIN + '/respaldo', BIN + '/respaldo-vault', ROOT + '/.bin/restic'):
            shutil.copy(program, self.bin)
        if disk_mb:
            image = self.dir + '/disk.img'
            sh('truncate', '-s', f'{disk_mb}M', image), sh('mkfs.ext4', '-q', '-m0', image), sh('mount', '-o', 'loop', image, self.home)

    def check(self, passed, what):
        self.failed += not passed
        print(f"[{self.name}] {'ok  ' if passed else 'FAIL'} {what}", flush=True)

    def note(self, text):
        print(f'[{self.name}]      {text}', flush=True)

    def cleanup(self):
        if self.vault:
            self.vault.kill(), self.vault.wait()
        if os.path.ismount(self.home):
            sh('umount', '-l', self.home)
        shutil.rmtree(self.dir, ignore_errors=True)

    # Machines

    def spawn(self, args, group=None, **options):
        def become():
            if group:
                group.enter()
            os.setgroups([]), os.setgid(USER), os.setuid(USER)
        env = {'PATH': '/usr/bin:/bin', 'HOME': self.home, 'RESPALDO_RETRY_MINUTES': '2'}
        return subprocess.Popen(args, preexec_fn=become, cwd=self.home, env=env, text=True, **options)

    def agent(self, *args, machine='m1', **options):
        return self.spawn([self.bin + '/respaldo', '--config', f'{self.home}/{machine}/config.toml', *args], **options)

    def run(self, *args, code=0, **options):
        p = self.agent(*args, stdout=subprocess.PIPE, stderr=subprocess.PIPE, **options)
        p.out, p.err = p.communicate()
        if code is not None and p.returncode != code:
            raise SystemExit(f'[{self.name}] FAIL {args}: exit code {p.returncode}\n{p.out[-1500:]}{p.err[-1500:]}')
        return p

    def setup(self, apps=(('m1', 'site'), ('m2', 'shop')), exclude=()):
        machines, names = {}, {app for _, app in apps}
        for machine in dict(apps):
            folder = f'{self.home}/{machine}'
            os.makedirs(folder), os.chmod(folder, 0o700)
            mine = [app for m, app in apps if m == machine]
            with open(folder + '/config.toml', 'w') as f:
                f.write(f'server = "http://127.0.0.1:{self.port}"\nmachine = "{machine}"\nstate_dir = "state"\n')
                for app in mine:
                    f.write(f'[apps.{app}]\npaths = ["{self.home}/data"]\npassword_file = "password"\nexclude = {json.dumps(list(exclude))}\n')
            with open(folder + '/password', 'w') as f:
                f.write('test')
            os.chmod(folder + '/password', 0o600)
        sh('chown', '-R', f'{USER}:{USER}', self.home)
        for machine in dict(apps):
            self.run('terms', '--accept', machine=machine)
            machines[machine] = {'public': self.run('keygen', machine=machine).out.strip(), 'apps': [a for m, a in apps if m == machine]}
        with open(self.dir + '/password', 'w') as f:
            f.write('test')
        with open(self.dir + '/vault.json', 'w') as f:
            json.dump({'machines': machines, 'apps': {a: {'password_file': self.dir + '/password'} for a in names}}, f)
        self.start_vault()
        self.run('init', 'site')

    # Vault

    def start_vault(self):
        self.vault = subprocess.Popen(
            [self.bin + '/respaldo-vault', '--data', self.srv, '--config', self.dir + '/vault.json', '--listen', f'127.0.0.1:{self.port}', '--restic', self.bin + '/restic', '--accept-terms'],
            stdout=subprocess.PIPE, stderr=open(self.dir + '/vault.log', 'a'), text=True)
        assert self.vault.stdout.readline().startswith('listening'), open(self.dir + '/vault.log').read()

    def kill_vault(self):
        self.vault.kill(), self.vault.wait()

    def restic(self, *args):
        env = {'RESTIC_PASSWORD': 'test', 'PATH': '/usr/bin:/bin', 'HOME': self.dir}
        return subprocess.run([self.bin + '/restic', '-r', self.srv + '/apps/site', '--no-cache', *args], env=env, capture_output=True, text=True)

    def verify(self):
        r = self.restic('check', '--read-data')
        self.check(r.returncode == 0, 'official restic check --read-data' + ('' if r.returncode == 0 else '\n' + (r.stdout + r.stderr)[-900:]))

    def stored(self):
        return sum(e.stat().st_size for d in os.scandir(self.srv + '/apps/site/data') for e in os.scandir(d.path))

    def backups(self):
        return json.loads(self.run('list', 'site', '--json').out)

    def wait_stored(self, size, process):
        while self.stored() < size and process.poll() is None:
            time.sleep(.02)


class MemoryLimit:
    """A memory limit for one process tree, on either version of cgroups."""

    def __init__(self, name, size):
        self.v2 = os.path.exists('/sys/fs/cgroup/cgroup.controllers')
        self.dir = f"/sys/fs/cgroup/{'' if self.v2 else 'memory/'}respaldo-{name}"
        if self.v2:
            write('/sys/fs/cgroup/cgroup.subtree_control', '+memory')
        os.makedirs(self.dir, exist_ok=True)
        write(self.dir + ('/memory.max' if self.v2 else '/memory.limit_in_bytes'), size)
        if self.v2 and os.path.exists(self.dir + '/memory.swap.max'):
            write(self.dir + '/memory.swap.max', 0)

    def enter(self):
        write(self.dir + '/cgroup.procs', os.getpid())

    def kills(self):
        text = open(self.dir + ('/memory.events' if self.v2 else '/memory.oom_control')).read()
        return dict(line.split() for line in text.splitlines()).get('oom_kill', '0')


def write(path, value):
    with open(path, 'w') as f:
        f.write(str(value))


def sh(*args):
    return subprocess.run(args, check=True, capture_output=True, text=True).stdout


def blob(path, mb, seed):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    r = random.Random(seed)
    with open(path, 'wb') as f:
        for _ in range(mb):
            f.write(r.randbytes(MB))


def manifest(root):
    out = {}
    for folder, dirs, files in os.walk(root):
        for name in dirs + files:
            path = os.path.join(folder, name)
            s = os.lstat(path)
            link = stat.S_ISLNK(s.st_mode)
            content = os.readlink(path) if link else hashlib.file_digest(open(path, 'rb'), 'sha256').hexdigest() if stat.S_ISREG(s.st_mode) else ''
            out[os.path.relpath(path, root)] = (oct(s.st_mode), s.st_uid, s.st_gid, None if link else s.st_mtime_ns, content)
    return out


def attack(b):
    """What someone without the right to do so might try."""
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey as Key
    blob(b.home + '/data/f.bin', 20, 1), b.setup(), b.run('now', 'site')
    before = b.stored()
    keys = {m: Key.from_private_bytes(bytes.fromhex(open(f'{b.home}/{m}/machine.key').read())) for m in ('m1', 'm2')}

    def ask(method, path, body=b'', machine='m1', key=None, at=None, nonce=None, sign=True, sent=None, signed_path=None):
        at, nonce, digest = str(at or int(time.time() * 1000)), nonce or os.urandom(16).hex(), hashlib.sha256(body).hexdigest()
        message = b'respaldo-req-v1'
        for part in (method, signed_path or path, machine, at, nonce, digest):
            message += len(part.encode()).to_bytes(4, 'big') + part.encode()
        headers = {'machine': machine, 'time': at, 'nonce': nonce, 'body': digest, 'signature': (key or keys[machine]).sign(message).hex()} if sign else {}
        c = http.client.HTTPConnection('127.0.0.1', b.port, timeout=10)
        c.putrequest(method, path, skip_accept_encoding=True)
        sent = body if sent is None else sent
        for k, v in headers.items():
            c.putheader('x-respaldo-' + k, v)
        c.putheader('content-length', str(len(sent)))
        c.endheaders(sent)
        return c.getresponse().status

    new = b'new data'
    name = hashlib.sha256(new).hexdigest()
    snapshot = os.listdir(b.srv + '/apps/site/snapshots')[0]
    pack = next(f for _, _, files in os.walk(b.srv + '/apps/site/data') for f in files)
    now = int(time.time() * 1000)
    clean = hashlib.sha256(b'clean').hexdigest()
    b.check(ask('POST', f'/site/data/{name}', new) == 409, 'data without an open backup: refused')
    b.check(ask('POST', '/site/run/begin') == 200, 'a backup can begin')
    for want, what, got in [
        (200, 'a correct request is accepted', ask('POST', f'/site/data/{name}', new)),
        (403, 'not signed', ask('GET', '/site/config', sign=False)),
        (403, 'signed with another key', ask('POST', f'/site/data/{name}', new, key=Key.generate())),
        (403, 'unknown machine', ask('GET', '/site/config', machine='mx', key=keys['m1'])),
        (403, 'machine 2 reads the app of machine 1', ask('GET', '/site/config', machine='m2')),
        (403, 'machine 2 writes to the app of machine 1', ask('POST', f'/site/data/{name}', new, machine='m2')),
        (403, 'machine 2 begins a backup of machine 1', ask('POST', '/site/run/begin', machine='m2')),
        (403, 'signature taken from another address', ask('GET', '/site/config', signed_path='/site/keys/')),
        (403, 'request from 10 minutes ago', ask('GET', '/site/config', at=now - 600_000)),
        (403, 'request from the future', ask('GET', '/site/config', at=now + 600_000)),
        (403, 'delete a backup', ask('DELETE', f'/site/snapshots/{snapshot}')),
        (403, 'delete data', ask('DELETE', f'/site/data/{pack}')),
        (403, 'delete the config', ask('DELETE', '/site/config')),
        (403, 'replace the config', ask('POST', '/site/config', b'other')),
        (403, 'add a key', ask('POST', f'/site/keys/{name}', new)),
        (403, 'pass off an old backup as this one', ask('POST', f'/site/run/finish/{snapshot}')),
        (404, 'claim a backup that is not there', ask('POST', f"/site/run/finish/{'a' * 64}")),
        (400, 'content changed on the way', ask('POST', f'/site/data/{clean}', b'clean', sent=b'virus')),
        (400, 'a name that is not the hash', ask('POST', f"/site/data/{'a' * 64}", b'x')),
        (400, 'a path with ..', ask('GET', '/site/data/../../vault.json')),
        (400, 'an encoded path', ask('GET', '/site/snapshots/%2e%2e%2fconfig')),
        (400, 'an app name with ..', ask('GET', '/../config')),
    ]:
        b.check(got == want, f'{what}: {got}')
    same = dict(at=int(time.time() * 1000), nonce='ab' * 16)
    first, second = ask('GET', '/site/config', **same), ask('GET', '/site/config', **same)
    b.check((first, second) == (200, 403), f'the same request sent twice: {first}, then {second}')
    old = dict(at=int(time.time() * 1000), nonce='cd' * 16)
    ask('GET', '/site/config', **old), b.kill_vault(), b.start_vault()
    b.check(ask('GET', '/site/config', **old) == 425, 'an old request sent again after the vault restarts')
    for file in ('machine.key', 'password'):
        os.chmod(f'{b.home}/m1/{file}', 0o644)
        r = b.run('list', 'site', code=1)
        b.check('can be read by other users' in r.err, f'the agent refuses a {file} that others can read')
        os.chmod(f'{b.home}/m1/{file}', 0o600)
    os.remove(f'{b.srv}/apps/site/data/{name[:2]}/{name}')
    b.check(b.stored() == before, 'the original backup is untouched')


def killed(b):
    """The machine dies at 10, 50 and 90%. The next backup must not send everything again."""
    total = 900
    [blob(f'{b.home}/data/{i}.bin', 90, i) for i in range(10)], b.setup()
    for percent in (10, 50, 90):
        p = b.agent('now', 'site', stderr=subprocess.DEVNULL)
        b.wait_stored(total * MB * percent // 100, p)
        early = p.poll() is None
        p.kill(), p.wait(), time.sleep(.3)
        left = subprocess.run(['pgrep', '-u', str(USER), '-f', f'{b.home}/'], capture_output=True, text=True).stdout.split()
        b.check(early and not left, f'killed at {b.stored() // MB} of {total} MB, and nothing keeps running')
    b.check(b.backups() == [], 'no false success after 3 kills')
    b.run('now', 'site')
    b.check(len(b.backups()) == 1, 'the next backup finishes')
    b.check(b.stored() < total * MB * 1.1, f'sent {b.stored() // MB} MB in total for {total} MB of data')


def stopped(b):
    """The user presses Ctrl+C, or the system asks the backup to stop."""
    [blob(f'{b.home}/data/{i}.bin', 80, i) for i in range(5)], b.setup()
    for s in (signal.SIGINT, signal.SIGTERM):
        p = b.agent('now', 'site', stderr=subprocess.DEVNULL)
        b.wait_stored(b.stored() + 100 * MB, p)
        p.send_signal(s)
        b.check(p.wait(20) == 1, f'{s.name}: stops with an error code')
        b.check(os.listdir(b.srv + '/apps/site/locks') == [], f'{s.name}: leaves no lock')
    b.check(b.backups() == [], 'no false success')
    b.run('now', 'site')
    b.check(b.stored() < 400 * MB * 1.1, f'sent {b.stored() // MB} MB in total for 400 MB of data')


def server_dies(b):
    """The server is killed 3 times during one backup."""
    [blob(f'{b.home}/data/{i}.bin', 100, i) for i in range(9)], b.setup()
    p = b.agent('now', 'site', stderr=subprocess.DEVNULL)
    for mb in (100, 400, 700):
        b.wait_stored(mb * MB, p)
        b.check(p.poll() is None, f'server killed at {b.stored() // MB} MB')
        b.kill_vault(), time.sleep(1.5), b.start_vault()
    b.check(p.wait() == 0, 'the backup finishes by itself')
    b.check(b.stored() < 900 * MB * 1.05, f'sent {b.stored() // MB} MB for 900 MB of data')
    b.check(os.listdir(b.srv + '/uploads') == [], 'no temporary files are left')


def full_disk(b):
    """Almost no free space, 1 GB of memory, no root."""
    data = 1500
    [blob(f'{b.home}/data/{i}.bin', data // 10, i) for i in range(10)], b.setup()
    free = lambda: os.statvfs(b.home).f_bavail * os.statvfs(b.home).f_frsize
    limit = MemoryLimit(b.name, 1 << 30)
    sh('fallocate', '-l', str(free() - 80 * MB), b.home + '/filler')
    for what in ('first backup', 'second backup'):
        start = low = free()
        t = time.time()
        p = b.agent('now', 'site', group=limit, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        while p.poll() is None:
            low = min(low, free())
            time.sleep(.01)
        out = p.stdout.read()
        b.check(p.returncode == 0, f'{what} with {start // MB} MB free: {time.time() - t:.0f} s' + ('' if p.returncode == 0 else '\n' + out[-800:]))
        b.check(start - low < 70 * MB, f'temporary space: {(start - low) // MB} MB at most')
    b.check(limit.kills() == '0', 'never killed for using too much memory')
    os.remove(b.home + '/filler'), sh('fallocate', '-l', str(free() - 40 * MB), b.home + '/filler')
    r = b.run('now', 'site', code=1)
    b.check('at least 70 MB' in r.err, 'with 40 MB free it refuses, and says why')


def restore(b):
    """What comes back is identical, and small changes stay small."""
    data = b.home + '/data'
    blob(data + '/big.bin', 700, 1), blob(data + '/ăîșț/日本 space\n.txt', 1, 2)
    open(data + '/empty', 'w').close(), os.makedirs(data + '/empty-dir'), os.chmod(data + '/empty-dir', 0o750)
    write(data + '/.env', 'SECRET=1'), os.chmod(data + '/.env', 0o600), os.utime(data + '/.env', ns=(1_000_000_007, 1_000_000_007))
    write(data + '/script.sh', '#!/bin/sh'), os.chmod(data + '/script.sh', 0o755)
    os.symlink('../missing', data + '/broken'), os.symlink('big.bin', data + '/link'), os.link(data + '/empty', data + '/empty2')
    for i in range(3000):
        write(f'{data}/ăîșț/{i}', i)
    os.makedirs(data + '/skip'), write(data + '/skip/x', 'x')
    b.setup(exclude=['skip']), b.run('now', 'site', '--label', 'before deploy')
    b.check(b.backups()[0]['tags'] == ['before deploy'], 'the label is saved')
    b.run('restore', 'site', '--target', b.home + '/back')
    shutil.rmtree(data + '/skip')
    os.utime(data, ns=(0, 0))
    want, got = manifest(data), manifest(b.home + '/back' + data)
    b.check(want == got, f'{len(want)} entries are identical: content, permissions, times, links, Unicode names, and the excluded folder is not there')
    if want != got:
        b.note(str([(k, want.get(k), got.get(k)) for k in {*want, *got} if want.get(k) != got.get(k)][:4]))
    b.check(os.path.samefile(f'{b.home}/back{data}/empty', f'{b.home}/back{data}/empty2'), 'hard links are kept')
    b.check('not empty' in b.run('restore', 'site', '--target', b.home + '/back', code=1).err, 'it refuses a folder that is not empty')
    b.run('restore', 'site', '--target', b.home + '/one', '--only', data + '/.env')
    b.check([f for _, _, fs in os.walk(b.home + '/one') for f in fs] == ['.env'], 'one file can be restored alone')
    before = b.stored()
    with open(data + '/big.bin', 'r+b') as f:
        f.seek(300 * MB + 123), f.write(random.randbytes(MB))
    b.run('now', 'site')
    b.check(b.stored() - before < 12 * MB, f'1 MB changed in a file of 700 MB: sent {(b.stored() - before) / MB:.1f} MB')
    before, t = b.stored(), time.time()
    b.run('now', 'site')
    b.check(b.stored() - before < MB, f'nothing changed: sent {(b.stored() - before) // 1024} KB in {time.time() - t:.1f} s')


def rules(b):
    """Two backups at once, unreadable files, and a server that disappears."""
    fresh = b.spawn([b.bin + '/respaldo', '--config', b.home + '/new/config.toml', 'keygen'], stdin=subprocess.DEVNULL, stderr=subprocess.PIPE)
    b.check('respaldo terms --accept' in fresh.communicate()[1] and fresh.returncode == 1, 'the agent does nothing until the terms are accepted')
    server = subprocess.run([b.bin + '/respaldo-vault', '--data', b.dir + '/x', '--config', '/dev/null'], capture_output=True, text=True)
    b.check('--accept-terms' in server.stderr and server.returncode == 1 and not os.path.exists(b.dir + '/x'), 'the vault does not start until the terms are accepted')
    [blob(f'{b.home}/data/{i}.bin', 60, i) for i in range(5)]
    b.setup(apps=(('m1', 'site'), ('m2', 'site')))
    p = b.agent('now', 'site', stderr=subprocess.DEVNULL)
    b.wait_stored(50 * MB, p)
    b.check('already running' in b.run('now', 'site', code=1).err, 'a second backup on the same machine is refused')
    b.check('another machine' in b.run('now', 'site', code=1, machine='m2').err, 'a second machine has to wait')
    b.check(p.wait() == 0, 'the first one is not disturbed')
    b.run('now', 'site', machine='m2')
    b.check(len(b.backups()) == 2, 'afterwards the second machine can go')
    write(b.home + '/data/secret', 'x'), os.chmod(b.home + '/data/secret', 0)
    r = b.run('now', 'site', '--json', code=3)
    b.check(json.loads(r.out)['warnings'], 'an unreadable file gives a warning and exit code 3, and the rest is saved')
    b.kill_vault()
    p = b.agent('now', 'site', stderr=subprocess.PIPE)
    time.sleep(2), b.start_vault()
    b.check(p.wait() == 3, 'a backup waits for a server that is restarting')


SCENARIOS = {f.__name__.replace('_', '-'): f for f in (attack, killed, stopped, server_dies, full_disk, restore, rules)}


def main():
    names = sys.argv[1:] or list(SCENARIOS)
    if len(names) > 1:  # each in its own process, all at once
        jobs = [subprocess.Popen([sys.executable, __file__, n]) for n in names]
        sys.exit(any([j.wait() for j in jobs]))
    name = names[0]
    b = Bench(name, 9100 + list(SCENARIOS).index(name), disk_mb=2700 if name == 'full-disk' else None)
    try:
        SCENARIOS[name](b)
        b.verify()
    finally:
        log = b.dir + '/vault.log'
        if (b.failed or sys.exc_info()[0]) and os.path.exists(log):
            b.note('vault log:\n' + open(log).read()[-1500:])
        b.cleanup()
    print(f"[{name}] {'FAILED' if b.failed else 'PASSED'}", flush=True)
    sys.exit(b.failed > 0)


if __name__ == '__main__':
    main()
