#!/usr/bin/env python3
"""End-to-end scenarios on the real programs. Linux only, run as root: sudo tests/e2e/run.py [scenario...]

Root is only needed to prepare the test: a small disk, a memory limit and a separate user. Respaldo
itself always runs as that user. Every scenario ends with an official `restic check --read-data`.
"""
import fcntl, glob, hashlib, http.client, io, json, os, random, re, shutil, signal, socket, sqlite3, stat, subprocess, sys, tarfile, tempfile, threading, time, urllib.parse, zipfile

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
BIN = os.environ.get('RESPALDO_BIN', ROOT + '/target/x86_64-unknown-linux-musl/release')
MB = 1 << 20
USER = 65534  # nobody: PostgreSQL only runs for a user that has a name


class Bench:
    """One vault and the machines that use it, in a folder of their own."""

    def __init__(self, name, port):
        self.name, self.port, self.failed = name, port, 0
        self.address = port  # where the machines find the vault
        self.dir = tempfile.mkdtemp(prefix='respaldo-', dir=os.environ.get('RESPALDO_WORK'))
        self.home, self.srv = self.dir + '/home', self.dir + '/srv'
        self.vault = None
        self.app = 'me.site'  # the one that is checked in the end
        os.makedirs(self.home), os.makedirs(self.srv), os.makedirs(self.dir + '/panel')  # as empty as before the panel starts
        os.chmod(self.dir, 0o755)
        # The test user may not be allowed into the folder of the project.
        self.bin = self.dir + '/bin'
        os.makedirs(self.bin)
        for program in (BIN + '/respaldo', BIN + '/respaldo-vault', ROOT + '/.bin/restic'):
            shutil.copy(program, self.bin)

    def small_disk(self, folder, mb):
        image = folder + '.img'
        sh('truncate', '-s', f'{mb}M', image), sh('mkfs.ext4', '-q', '-m0', image), sh('mount', '-o', 'loop', image, folder)

    def check(self, passed, what):
        self.failed += not passed
        print(f"[{self.name}] {'ok  ' if passed else 'FAIL'} {what}", flush=True)

    def note(self, text):
        print(f'[{self.name}]      {text}', flush=True)

    def cleanup(self):
        if self.vault:
            self.vault.kill(), self.vault.wait()
        for folder in (self.home, self.srv):
            if os.path.ismount(folder):
                sh('umount', '-l', folder)
        shutil.rmtree(self.dir, ignore_errors=True)

    # Machines

    def spawn(self, args, group=None, **options):
        def become():
            if group:
                group.enter()
            os.setgroups([]), os.setgid(USER), os.setuid(USER)
        env = {'PATH': self.bin + ':/usr/bin:/bin', 'HOME': self.home}
        return subprocess.Popen(args, preexec_fn=become, cwd=self.home, env=env, text=True, **options)

    def agent(self, *args, machine='m1', **options):
        return self.spawn([self.bin + '/respaldo', '--config', f'{self.home}/{machine}/config.toml', *args], **options)

    def run(self, *args, code=0, **options):
        p = self.agent(*args, stdout=subprocess.PIPE, stderr=subprocess.PIPE, **options)
        p.out, p.err = p.communicate()
        if code is not None and p.returncode != code:
            raise SystemExit(f'[{self.name}] FAIL {args}: exit code {p.returncode}\n{p.out[-1500:]}{p.err[:1500]}')
        return p

    def setup(self, apps=(('m1', 'site'), ('m2', 'shop')), exclude=(), init=True, **options):
        os.makedirs(self.dir + '/secrets')
        with open(self.dir + '/secrets/vault.json', 'w') as f:
            json.dump({'reserve_mb': 0, **options}, f)
        self.start_vault()
        for machine, app in apps:
            self.new_machine(machine, f'[apps.{app}]\npaths = ["{self.home}/data"]\nexclude = {json.dumps(list(exclude))}\n')
            self.link(machine)
        for machine, app in apps:
            if init and app == 'site':
                self.allow(machine) if machine != 'm1' else None
                self.run('init', 'site', machine=machine)

    def new_machine(self, machine, settings=''):
        folder = f'{self.home}/{machine}'
        os.makedirs(folder), os.chmod(folder, 0o700), write(folder + '/config.toml', 'state_dir = "state"\n' + settings)
        sh('chown', '-R', f'{USER}:{USER}', self.home)
        self.run('terms', '--accept', machine=machine)

    def link(self, machine, *args, apps=(), **options):
        """Lets a machine in with a token, as somebody who sets up many machines would."""
        token = self.owner('POST', 'tokens', {'machine': 'me.' + machine, 'apps': apps})['token']
        return self.run('link', f'http://127.0.0.1:{self.address}', '--token', token, *args, machine=machine, **options)

    def allow(self, machine, *apps):
        self.owner('PUT', 'machines/me.' + machine, apps or ['me.site'])

    def ask(self, method, path, body=b'', machine='m1', key=None, at=None, nonce=None, sign=True, sent=None, signed_path=None, answer=True, name=None, headers=()):
        """One request as a machine would sign it, or not quite."""
        from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey as Key
        key = key or Key.from_private_bytes(bytes.fromhex(open(f'{self.home}/{machine}/machine.key').read()))
        at, nonce, digest = str(at or int(time.time() * 1000)), nonce or os.urandom(16).hex(), hashlib.sha256(body).hexdigest()
        machine, message = name or 'me.' + machine, b'respaldo-req-v1'
        for part in (method, signed_path or path, machine, at, nonce, digest):
            message += len(part.encode()).to_bytes(4, 'big') + part.encode()
        signed = {'machine': machine, 'time': at, 'nonce': nonce, 'body': digest, 'signature': key.sign(message).hex()} if sign else {}
        c = http.client.HTTPConnection('127.0.0.1', self.port, timeout=10)
        c.putrequest(method, path, skip_accept_encoding=True)
        sent = body if sent is None else sent
        for k, v in [*(('x-respaldo-' + k, v) for k, v in signed.items()), *headers]:
            c.putheader(k, v)
        c.putheader('content-length', str(len(sent)))
        c.endheaders(sent)
        return c.getresponse().status if answer else c.close()

    # Vault

    def vault_command(self):
        return [self.bin + '/respaldo-vault', '--data', self.srv, '--config', self.dir + '/secrets/vault.json', '--listen', f'127.0.0.1:{self.port}', '--restic', self.bin + '/restic', '--panel-data', self.dir + '/panel', '--accept-terms']

    def start_vault(self):
        limit = time.time() + 60
        while True:
            self.vault = subprocess.Popen(self.vault_command(), stdout=subprocess.PIPE, stderr=open(self.dir + '/vault.log', 'a'), text=True)
            if self.vault.stdout.readline().startswith('listening'):
                return
            # A restic that the last vault started may still have to end.
            log = open(self.dir + '/vault.log').read()
            assert self.vault.wait() and log.rstrip().endswith('already uses ' + self.srv) and time.time() < limit, log
            time.sleep(.2)

    def kill_vault(self):
        self.vault.kill(), self.vault.wait()

    def stop_vault(self):
        """Also waits for a restic that the vault started."""
        self.kill_vault(), self.wait_unlocked()

    def wait_unlocked(self):
        with open(self.srv + '/lock') as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)

    def owner(self, method, path, *body, code=200):
        """What only the owner of the server may do. Returns the answer."""
        c = http.client.HTTPConnection('vault')
        c.sock = socket.socket(socket.AF_UNIX)
        c.sock.connect(self.srv + '/admin/socket')
        c.request(method, '/' + path, *(json.dumps(value).encode() for value in body), headers={'content-type': 'application/json'})
        r = c.getresponse()
        text = r.read().decode()
        if r.status != code:
            raise SystemExit(f'[{self.name}] FAIL {method} {path}: {r.status} {text}')
        return json.loads(text) if text[:1] in ('{', '[') else text

    def admin(self, action, code=200):
        self.owner('POST', action, code=code)
        self.check(True, f'the owner asks {action}: {code}')

    def wait(self, done, what):
        limit = time.time() + 60  # the vault deletes nothing in its first 20 seconds
        while not done() and time.time() < limit:
            time.sleep(.1)
        self.check(done(), what)

    def restic(self, *args):
        env = {'RESTIC_PASSWORD_FILE': self.dir + '/secrets/passwords/' + self.app, 'PATH': '/usr/bin:/bin', 'HOME': self.dir}
        return subprocess.run([self.bin + '/restic', '-r', self.srv + '/apps/' + self.app, '--no-cache', *args], env=env, capture_output=True, text=True)

    def verify(self):
        self.stop_vault()
        r = self.restic('check', '--read-data')
        self.check(r.returncode == 0, 'official restic check --read-data' + ('' if r.returncode == 0 else '\n' + (r.stdout + r.stderr)[-900:]))

    def stored(self):
        return sum(e.stat().st_size for d in os.scandir(self.srv + '/apps/me.site/data') for e in os.scandir(d.path))

    def restic_snapshots(self):
        return json.loads(self.restic('snapshots', '--json', '--no-lock').stdout)

    def backups(self):
        return json.loads(self.run('list', 'site', '--json').out)

    def wait_stored(self, size, process):
        while self.stored() < size and process.poll() is None:
            time.sleep(.02)


def leave_free(folder, mb):
    sh('fallocate', '-l', str(shutil.disk_usage(folder).free - mb * MB), folder + '/filler')


class Proxy:
    """A connection between the machines and the vault that is slow, or loses or changes requests or answers."""

    def __init__(self, bench, rate=None):
        self.port, self.rate, self.block, self.lose, self.lost = bench.port, rate, None, None, threading.Event()
        self.sent = 0  # bytes on the way to the vault
        self.change = None  # what to replace in the answers, and with what
        self.listener = socket.create_server(('127.0.0.1', 0))
        bench.address = self.listener.getsockname()[1]
        threading.Thread(target=self.accept, daemon=True).start()

    def accept(self):
        while True:
            machine, _ = self.listener.accept()
            vault = socket.socket()
            if vault.connect_ex(('127.0.0.1', self.port)):
                machine.close()
                continue
            asked = []  # set once a request with `block` or `lose` in it has come
            threading.Thread(target=self.pump, args=(machine, vault, asked, True), daemon=True).start()
            threading.Thread(target=self.pump, args=(vault, machine, asked, False), daemon=True).start()

    def pump(self, source, target, asked, up):
        try:
            while data := source.recv(16384):
                for lost in (self.block, self.lose):
                    if up and lost and lost in data:
                        asked.append(lost)
                if up:
                    self.sent += len(data)
                if up and self.rate:
                    time.sleep(len(data) / self.rate)
                if asked and (not up or asked[0] == self.block):
                    self.lost.set()
                    continue
                target.sendall(data.replace(*self.change) if self.change and not up else data)
        except OSError:
            pass
        for end in (source, target):
            end.close()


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

    def remove(self):
        os.rmdir(self.dir)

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


BEGIN = b'{"last": []}'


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
    files = lambda: {path: entry for path, entry in manifest(b.srv + '/apps/me.site').items() if entry[-1]}
    before, ask = files(), b.ask

    new = b'new data'
    name = hashlib.sha256(new).hexdigest()
    snapshot = os.listdir(b.srv + '/apps/me.site/snapshots')[0]
    pack = next(f for _, _, files in os.walk(b.srv + '/apps/me.site/data') for f in files)
    now = int(time.time() * 1000)
    clean = hashlib.sha256(b'clean').hexdigest()
    b.check(ask('POST', f'/me.site/data/{name}', new) == 409, 'data without an open backup: refused')
    b.check(ask('POST', f'/me.site/locks/{name}', new) == 409, 'a lock without an open backup: refused')
    b.check(ask('POST', '/me.site/run/begin', BEGIN) == 200, 'a backup can begin')
    b.check(ask('POST', '/me.site/run/begin', BEGIN, at=now) == 425, 'an earlier request to begin arrives late: refused')
    finish = lambda number=2, **parts: json.dumps({'number': number, 'parts': parts, 'label': None, 'warnings': False}).encode()
    arrived = hashlib.sha256(b'snapshot').hexdigest()
    ask('POST', f'/me.site/snapshots/{arrived}', b'snapshot')
    for want, what, got in [
        (200, 'a correct request is accepted', ask('POST', f'/me.site/data/{name}', new)),
        (403, 'not signed', ask('GET', '/me.site/config', sign=False)),
        (403, 'signed with another key', ask('POST', f'/me.site/data/{name}', new, key=Key.generate())),
        (403, 'unknown machine', ask('GET', '/me.site/config', machine='mx', key=Key.generate())),
        (403, 'machine 2 reads the app of machine 1', ask('GET', '/me.site/config', machine='m2')),
        (403, 'machine 2 writes to the app of machine 1', ask('POST', f'/me.site/data/{name}', new, machine='m2')),
        (403, 'machine 2 begins a backup of machine 1', ask('POST', '/me.site/run/begin', BEGIN, machine='m2')),
        (403, 'signature taken from another address', ask('GET', '/me.site/config', signed_path='/me.site/keys/')),
        (403, 'request from 10 minutes ago', ask('GET', '/me.site/config', at=now - 600_000)),
        (403, 'request from the future', ask('GET', '/me.site/config', at=now + 600_000)),
        (403, 'delete a backup', ask('DELETE', f'/me.site/snapshots/{snapshot}')),
        (403, 'delete data', ask('DELETE', f'/me.site/data/{pack}')),
        (403, 'delete the config', ask('DELETE', '/me.site/config')),
        (403, 'replace the config', ask('POST', '/me.site/config', b'other')),
        (403, 'add a key', ask('POST', f'/me.site/keys/{name}', new)),
        (403, 'pass off an old backup as this one', ask('POST', '/me.site/run/finish', finish(files=snapshot))),
        (404, 'claim a backup that is not there', ask('POST', '/me.site/run/finish', finish(files='a' * 64))),
        (404, 'claim a backup of which only one part is there', ask('POST', '/me.site/run/finish', finish(database='a' * 64, files=arrived))),
        (403, 'claim another number', ask('POST', '/me.site/run/finish', finish(1, files=arrived))),
        (400, 'a backup without parts', ask('POST', '/me.site/run/finish', finish())),
        (400, 'a label that changes the terminal', ask('POST', '/me.site/run/finish', finish(files=arrived).replace(b'null', b'"\\u001b[2J"'))),
        (403, 'machine 2 lists the backups of machine 1', ask('GET', '/me.site/backups', machine='m2')),
        (400, 'content changed on the way', ask('POST', f'/me.site/data/{clean}', b'clean', sent=b'virus')),
        (400, 'a name that is not the hash', ask('POST', f"/me.site/data/{'a' * 64}", b'x')),
        (400, 'a path with ..', ask('GET', '/me.site/data/../../secrets')),
        (400, 'an encoded path', ask('GET', '/me.site/snapshots/%2e%2e%2fconfig')),
        (400, 'an app name with ..', ask('GET', '/../config')),
        (403, 'a one-time number that is too long', ask('GET', '/me.site/config', nonce='a' * 5000)),
    ]:
        b.check(got == want, f'{what}: {got}')
    for i in range(20):
        piece = os.urandom(4 * MB)
        ask('POST', f'/me.site/data/{hashlib.sha256(piece).hexdigest()}', piece, answer=False)
    limit, uploads = time.time() + 10, lambda: os.listdir(b.srv + '/uploads')
    while uploads() and time.time() < limit:
        time.sleep(.1)
    b.check(uploads() == [], 'machines that hang up during an upload leave no temporary files')
    same = dict(at=int(time.time() * 1000), nonce='ab' * 16)
    first, second = ask('GET', '/me.site/config', **same), ask('GET', '/me.site/config', **same)
    b.check((first, second) == (200, 403), f'the same request sent twice: {first}, then {second}')
    old = dict(at=int(time.time() * 1000), nonce='cd' * 16)
    ask('GET', '/me.site/config', **old), b.kill_vault(), b.start_vault()
    b.check(ask('GET', '/me.site/config', **old) == 425, 'an old request sent again after the vault restarts')
    for file in ('machine.key', 'passwords/site'):
        os.chmod(f'{b.home}/m1/{file}', 0o644)
        r = b.run('list', 'site', code=1)
        b.check('can be read by other users' in r.err, f'the agent refuses a {file} that others can read')
        os.chmod(f'{b.home}/m1/{file}', 0o600)
    os.remove(f'{b.srv}/apps/me.site/data/{name[:2]}/{name}')
    os.remove(f'{b.srv}/apps/me.site/snapshots/{arrived}')
    for path in files().keys() - before.keys():  # the uploads that arrived before the machine hung up
        os.remove(f'{b.srv}/apps/me.site/{path}') if path.startswith('data/') else None
    b.check(files() == before and len(b.backups()) == 1, 'the original backup is untouched, and the only one')


def killed(b):
    """The machine dies at 10, 50 and 90%. The next backup must not send everything again."""
    total = 900
    [blob(f'{b.home}/data/{i}.bin', 90, i) for i in range(10)], b.setup()
    for percent in (10, 50, 90):
        p = b.agent('now', 'site', stderr=subprocess.DEVNULL)
        b.wait_stored(total * MB * percent // 100, p)
        early = p.poll() is None
        p.kill(), p.wait()
        running = lambda: subprocess.run(['pgrep', '-u', str(USER), '-f', b.dir], capture_output=True).returncode == 0
        limit = time.time() + 10
        while running() and time.time() < limit:
            time.sleep(.1)
        b.check(early and not running(), f'killed at {b.stored() // MB} of {total} MB, and nothing keeps running')
    b.check(b.backups() == [], 'no false success after 3 kills')
    b.run('now', 'site')
    b.check(len(b.backups()) == 1, 'the next backup finishes')
    b.check(b.stored() < total * MB * 1.1, f'sent {b.stored() // MB} MB in total for {total} MB of data')


def stopped(b):
    """The user presses Ctrl+C, or the system asks the backup to stop."""
    proxy = Proxy(b)
    [blob(f'{b.home}/data/{i}.bin', 80, i) for i in range(5)], b.setup()
    for s, everyone in ((signal.SIGINT, False), (signal.SIGTERM, False), (signal.SIGINT, True)):
        p = b.agent('now', 'site', stderr=subprocess.DEVNULL, start_new_session=True)
        b.wait_stored(b.stored() + 60 * MB, p)
        # In a terminal Ctrl+C reaches the agent and restic at the same moment.
        os.killpg(p.pid, s) if everyone else p.send_signal(s)
        what = s.name + (' from a terminal' if everyone else '')
        b.check(p.wait(20) == 1, f'{what}: stops with an error code')
        b.check(os.listdir(b.srv + '/apps/me.site/locks') == [], f'{what}: leaves no lock')
    b.check(b.backups() == [], 'no false success')
    b.run('now', 'site')
    b.check(b.stored() < 400 * MB * 1.1, f'sent {b.stored() // MB} MB in total for 400 MB of data')
    proxy.block = b'/run/finish'
    p = b.agent('now', 'site', stderr=subprocess.PIPE)
    b.check(proxy.lost.wait(30), 'at the end the connection is lost')
    p.send_signal(signal.SIGTERM)
    b.check(p.wait(5) == 1 and 'before the server confirmed' in p.stderr.read(), 'it can still be stopped, and does not say that the backup is done')
    b.check(len(b.restic_snapshots()) == 2 and len(b.backups()) == 1, 'a backup that the server did not confirm is not in the list')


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
    b.kill_vault(), write(b.srv + '/state/me.site.run', '{"machine": "me.m1", "before": []}')
    restic = b.bin + '/restic'
    os.rename(restic, restic + '.real'), write(b.dir + '/slow', '')
    write(restic, f'#!/bin/sh\n[ -e {b.dir}/slow ] && sleep 3\nexec {restic}.real "$@"\n'), os.chmod(restic, 0o755)
    b.start_vault()
    b.check(b.ask('POST', '/me.site/run/begin', BEGIN) == 202, 'after a backup that was cut short the vault cleans up')
    time.sleep(.5), b.kill_vault()
    second = subprocess.run(b.vault_command(), capture_output=True, text=True, timeout=10)
    b.check(second.returncode == 1 and 'already uses' in second.stderr, 'a new vault waits until the restic of the dead one has ended')
    b.start_vault()
    b.check(b.ask('POST', '/me.site/run/begin', BEGIN) == 202, 'and cleans up again, because the first time did not finish')
    os.remove(b.dir + '/slow'), b.run('now', 'site')


def confirmed(b):
    """The vault stops at the worst moment: the backup is confirmed, but the machine does not know."""
    proxy = Proxy(b)
    blob(b.home + '/data/f.bin', 20, 1), b.setup()
    proxy.lose = b'/run/finish'
    p = b.agent('now', 'site', '--json', stdout=subprocess.PIPE)
    b.check(proxy.lost.wait(30), 'the answer is lost')
    b.kill_vault()
    proxy.lose = None
    b.start_vault()
    b.check(p.wait(90) == 0 and json.loads(p.stdout.read())['backup'] == 1, 'the machine asks again and gets the same answer')
    b.check([x['backup'] for x in b.backups()] == [1], 'the backup is there once')
    # The vault stops after it wrote the registry, and before it closed the run.
    b.kill_vault(), write(b.srv + '/state/me.site.run', '{"machine": "me.m1", "before": []}'), b.start_vault()
    book = json.load(open(b.srv + '/state/me.site.json'))
    b.check(b.ask('POST', '/me.site/run/finish', book['backups'][0]['proof']['body'].encode()) == 200, 'the machine asks again')
    b.check(not os.path.exists(b.srv + '/state/me.site.run') and len(b.backups()) == 1, 'and the run is closed')
    b.run('now', 'site')
    b.check([x['backup'] for x in b.backups()] == [1, 2], 'the next one gets the next number')
    b.stop_vault()
    good = open(b.srv + '/state/me.site.json').read()
    for what, content in (('damaged', good[:-20]), ('from another version', good.replace('"version":1', '"version":2'))):
        write(b.srv + '/state/me.site.json', content)
        r = subprocess.run(b.vault_command(), capture_output=True, text=True, timeout=10)
        b.check(r.returncode == 1 and 'state/me.site.json' in r.stderr, f'with a registry that is {what} the vault does not start, and names the file')
    write(b.srv + '/state/me.site.json', good)
    for what, path in (('registry', '/state/me.site.json'), ('folder with the backups', '/apps/me.site')):
        os.rename(b.srv + path, b.dir + '/gone')
        r = subprocess.run(b.vault_command(), capture_output=True, text=True, timeout=10)
        b.check(r.returncode == 1 and path in r.stderr, f'without the {what} of an app the vault does not start, and does not begin a new one')
        os.rename(b.dir + '/gone', b.srv + path)
    b.start_vault()
    b.kill_vault(), os.rename(b.srv, b.dir + '/gone'), os.makedirs(b.srv), b.start_vault()
    b.check('not set up' in b.run('list', 'site', code=1).err, 'when the disk of the server is not mounted, nobody hears that there are no backups')
    os.rename(b.srv, b.dir + '/empty'), os.rename(b.dir + '/gone', b.srv)
    try:
        b.ask('GET', '/me.site/backups')
    except (ConnectionError, http.client.HTTPException):
        pass
    b.check(b.vault.wait(10) == 1, 'when the disk is mounted after that, the vault stops, because it knows nothing about it')
    b.start_vault()
    b.check([x['backup'] for x in b.backups()] == [1, 2], 'and after a new start everything is there')


def signed(b):
    """The server is not trusted when a backup is restored."""
    os.makedirs(b.home + '/data'), write(b.home + '/data/f.txt', 'first'), b.setup(apps=(('m1', 'site'), ('m2', 'site'))), b.run('now', 'site')
    write(b.home + '/data/f.txt', 'second'), b.run('now', 'site')
    back, target = lambda: open(f'{b.home}/back{b.home}/data/f.txt').read(), ('--target', b.home + '/back')
    config, link = b.home + '/m2/config.toml', b.home + '/m2/link.toml'
    good, text = open(link).read(), open(config).read()
    b.check([x['verified'] for x in b.backups()] == [True, True], 'the machine recognizes its own backups')
    write(link, re.sub('"me.m1" = .*', '', good))
    b.check('is not known here' in b.run('restore', 'site', *target, code=1, machine='m2').err, 'another machine needs the public key of the first one')
    other = re.search('"me.m2" = (.*)', good)[1]
    write(config, text + f'\n[trust]\n"me.m1" = {other}\n')
    b.check('signature' in b.run('restore', 'site', *target, code=1, machine='m2').err, 'with the wrong key it refuses')
    b.run('init', 'site', machine='m2'), write(config, text)
    b.run('restore', 'site', *target, machine='m2')
    b.check(back() == 'second', 'with the right key it restores'), shutil.rmtree(b.home + '/back')

    book = json.load(open(b.srv + '/state/me.site.json'))
    first, second = book['backups']
    other = {**second, 'proof': {**second['proof'], 'body': first['proof']['body']}}
    for what, latest in (('with other content', other), ('that is an old one with a new date', {**second, 'proof': first['proof'], 'time_ms': second['time_ms'] + 86_400_000}), ('that is an old one with a new number', {**first, 'number': 2})):
        b.kill_vault(), write(b.srv + '/state/me.site.json', json.dumps({**book, 'backups': [first, latest]})), b.start_vault()
        r = b.run('restore', 'site', *target, code=1)
        b.check(re.search('signature|damaged', r.err) and not os.path.exists(b.home + '/back'), f'a backup {what} is refused, and nothing is written')
        b.check(b.run('list', 'site', code=None).returncode == 1 or [x['verified'] for x in b.backups()] == [True, False], 'the list says so too')
    b.kill_vault(), write(b.srv + '/state/me.site.json', json.dumps(book)), b.start_vault()
    write(link, re.sub('"me.m1" = .*', '', good))
    b.run('restore', 'site', *target, '--unverified', machine='m2')
    b.check(back() == 'second', 'with --unverified the owner can still get the data'), shutil.rmtree(b.home + '/back')
    one, two = (json.loads(x['proof']['body'])['parts']['files'] for x in (first, second))
    snapshots = b.srv + '/apps/me.site/snapshots/'
    os.rename(snapshots + two, b.dir + '/two'), shutil.copy(snapshots + one, snapshots + two)
    shutil.rmtree(b.home + '/m1/state/cache')
    b.run('restore', 'site', *target, code=1)
    b.check(not os.path.exists(f'{b.home}/back{b.home}/data/f.txt'), 'a snapshot whose content was replaced is refused')
    os.rename(b.dir + '/two', snapshots + two)
    proxy, link, before = Proxy(b), b.home + '/m1/link.toml', len(b.backups())
    text = open(link).read()
    write(link, text.replace(f':{b.port}', f':{b.address}'))
    proxy.change = (b'"size":', b'"sizE":')
    p = b.agent('now', 'site')
    time.sleep(5), b.check(p.poll() is None and len(b.owner('GET', 'me.site')) == before, 'a list of data that somebody changed on the way is not believed')
    proxy.change = None
    b.check(p.wait(60) == 0 and len(b.owner('GET', 'me.site')) == before + 1, 'and the backup goes on when the true one arrives'), write(link, text)


def retention(b):
    """Old backups go to the trash and then away, but never one with Keep or one of the last 3 good ones."""
    week, state, big = 7 * 24 * 3600 * 1000, b.srv + '/state/me.site.json', b.home + '/data/big.bin'
    proxy = Proxy(b)
    blob(big, 10, 0), b.setup(retention={'daily': 1, 'weekly': 0, 'monthly': 0})
    live = lambda: [x['backup'] for x in b.backups() if not x['trashed']]
    status = lambda: {x['backup']: (x['keep'], x['trashed'] and x['trashed']['by']) for x in b.backups()}

    def change_state(change):
        b.kill_vault()
        book = json.load(open(state))
        change(book), write(state, json.dumps(book)), b.start_vault()

    b.run('now', 'site'), b.run('keep', 'site', '1')
    for n in range(2, 7):
        blob(big, 10, n), b.run('now', 'site')
    b.wait(lambda: status() == {1: (True, None), 2: (False, 'retention'), 3: (False, 'retention'), 4: (False, None), 5: (False, None), 6: (False, None)}, 'the policy, the last 3 and Keep decide what goes to the trash')
    b.run('restore', 'site', '2', '--target', b.home + '/back')
    b.check(os.path.getsize(b.home + '/back' + big) == 10 * MB, 'a backup in the trash can still be restored')
    b.check('trash' in b.run('keep', 'site', '2', code=1).err, 'a machine cannot take a backup out of the trash')
    b.check(b.ask('POST', '/me.site/backups/1/unkeep') == 400 and b.ask('POST', '/me.site/backups/4/trash') == 400, 'a machine cannot remove Keep or use the trash')
    b.check(b.ask('POST', '/me.site/backups/4/keep', machine='m2') == 403, 'a machine cannot touch the backups of another app')
    b.check(stat.S_IMODE(os.stat(b.srv + '/admin').st_mode) == 0o700, 'only the owner of the server can reach the admin socket')
    b.admin('me.site/1/trash', 409), b.admin('me.site/9/keep', 404), b.admin('me.other/1/keep', 404), b.admin('me.site/3/untrash', 200), b.admin('me.site/5/trash', 200)
    b.check(live() == [1, 3, 4, 6] and status()[3] == (True, None), 'the owner can use the trash, and what comes back stays')

    proxy.block = b'/run/finish'
    p = b.agent('now', 'site', stderr=subprocess.PIPE)
    b.check(proxy.lost.wait(30), 'a backup is sent but not confirmed')
    p.send_signal(signal.SIGTERM), p.wait(60)
    proxy.block = None
    b.run('now', 'site')
    b.check(len(b.restic_snapshots()) == 8, 'its snapshot is still there')
    before = b.stored()

    def age(book):
        for backup in book['backups']:
            if backup['trashed']:
                backup['trashed']['age_ms'] = week - 3600 * 1000 * (backup['number'] == 5)
        book['loose'] = {k: week for k in book['loose']}
    b.check(len(json.load(open(state))['loose']) == 1, 'the server knows about it')
    b.kill_vault()
    restic, hold = b.bin + '/restic', b.dir + '/hold-'
    os.rename(restic, restic + '.real')
    write(restic, f"""#!/bin/sh
case " $* " in *" check "*) sleep 3;; esac # the daily check also begins after the start, and must not delay this
{restic}.real "$@"; code=$?
for step in forget prune; do
    case " $* " in *" $step "*) [ -e {hold}$step ] && mv {hold}$step {hold}$step.reached && sleep 1;; esac
done
exit $code
"""), os.chmod(restic, 0o755), write(hold + 'forget', ''), write(hold + 'prune', '')
    b.start_vault(), change_state(age)
    write(b.srv + '/state/me.site.run', '{"machine": "me.m1", "before": []}')  # of a machine that has been silent for days
    for step in ('forget', 'prune'):
        b.wait(lambda: os.path.exists(f'{hold}{step}.reached'), f'after 7 days the trash is emptied, and the server stops just after `{step}`')
        b.kill_vault()
        b.check([x['number'] for x in json.load(open(state))['backups'] if x['trashed']] == [5], 'the list does not offer what may be gone')
        b.start_vault()
    b.wait(lambda: json.load(open(state))['loose'] == {}, 'then it starts again and finishes')
    b.check(not os.path.exists(b.srv + '/state/me.site.run'), 'a machine whose data may be gone cannot finish its backup any more')
    b.check(sorted(status()) == [1, 3, 4, 5, 6, 8], 'and nothing is deleted an hour too early')
    b.check(len(b.restic_snapshots()) == 6 and b.stored() < before - 9 * MB, f'the space is free: {before // MB} MB before, {b.stored() // MB} MB now')
    for n in (1, 4, 8):
        b.run('restore', 'site', str(n), '--target', f'{b.home}/back{n}')
    b.check(os.path.getsize(b.home + '/back4' + big) == 10 * MB, 'the others can still be restored')


def space(b):
    """A limit for the backups, and a disk that fills up."""
    b.small_disk(b.srv, 600)
    big, state = b.home + '/data/big.bin', b.srv + '/state/me.site.json'
    blob(big, 20, 0), b.setup(limit_mb=70, reserve_mb=100, retention={'daily': 1, 'weekly': 0, 'monthly': 0})
    now = lambda n: (blob(big, 20, n), json.loads(b.run('now', 'site', '--json').out))[1]['notice'] or ''
    held = lambda: [x['backup'] for x in b.backups()]
    log = lambda: open(b.dir + '/vault.log').read()

    b.check([now(n) for n in range(1, 3)] == ['', ''], 'two backups fit under the limit')
    b.check('over 80% of their limit' in now(3), 'at 80% the backup warns')
    b.wait(lambda: 'over 80% of their limit' in log(), 'and so does the server')
    b.check('The server deletes what it can' in now(4), 'a backup says that it went over the limit')
    b.wait(lambda: held() == [2, 3, 4] and b.stored() < 61 * MB, 'to make room, a backup that is not needed does not wait in the trash')
    big_backup = lambda n: (blob(big, 60, n), json.loads(b.run('now', 'site', '--json').out))[1]
    big_backup(5), b.wait(lambda: 'choose what to delete' in log(), 'when that is not enough, the owner has to decide')
    b.check('choose what to delete' in (big_backup(6)['notice'] or ''), 'and backups go on, with a warning')
    b.wait(lambda: held() == [4, 5, 6], 'the last 3 good ones stay, also above the limit')
    report = b.owner('GET', 'me.site/space')
    frees = {x['backup']: x['frees'] // MB for x in report['backups']}
    b.check(frees == {4: 20, 5: 60, 6: 60} and report['backups'][-1]['backup'] == 4 and report['space']['used'] > 140 * MB, f'the server says what each backup frees, the most first: {frees} MB')

    cleaned = log().count('choose what to delete')
    b.admin('me.site/5/delete', 409), b.admin('me.site/5/trash')
    b.wait(lambda: log().count('choose what to delete') > cleaned, 'the server cleans up')
    b.check(held() == [4, 5, 6] and b.stored() > 140 * MB, 'what the owner puts in the trash stays there, even when there is no space')
    b.admin('me.site/5/delete'), b.admin('me.site/6/trash'), b.admin('me.site/6/delete')
    b.wait(lambda: held() == [4] and b.stored() < 21 * MB, 'until the owner deletes it')
    b.wait(lambda: 'there is enough space again' in log(), 'and then the server says that all is well')

    blob(big, 200, 8)
    p = b.agent('now', 'site')
    b.wait_stored(90 * MB, p), p.kill(), p.wait()
    for kind in ('index', 'snapshots', 'data'):
        junk = ('junk for ' + kind).encode()
        b.check(b.ask('POST', f'/me.site/{kind}/{hashlib.sha256(junk).hexdigest()}', junk) == 200, f'a machine leaves junk in {kind}')
    b.kill_vault()
    b.check(b.stored() > 80 * MB and len(os.listdir(b.srv + '/apps/me.site/snapshots')) == 2, 'its backup is cut short, and what it sent is over the limit')
    os.remove(b.srv + '/state/me.site.run'), b.start_vault()  # as if the machine was silent for 15 minutes
    b.wait(lambda: b.stored() < 21 * MB, 'the vault deletes what belongs to no backup, also when restic stumbles over the junk')
    b.run('restore', 'site', '4', '--target', b.home + '/back')
    b.check(os.path.getsize(b.home + '/back' + big) == 20 * MB, 'and the good backup is whole')

    leave_free(b.srv, 140), blob(big, 100, 7)
    r = b.run('now', 'site', code=1)
    b.check('takes no new backups' in r.err and shutil.disk_usage(b.srv).free > 80 * MB, 'a backup stops before it uses the space that the server needs for itself')
    os.remove(b.srv + '/filler'), leave_free(b.srv, 90)
    b.check('takes no new backups' in b.run('now', 'site', code=1).err and b.ask('POST', '/me.site/run/begin', BEGIN) == 507, 'the next one is refused at the beginning')
    b.check(b.ask('POST', '/me.site/index/' + hashlib.sha256(b'x').hexdigest(), b'x') == 507, 'nothing else can fill the space that the server needs')
    b.kill_vault(), b.start_vault()
    b.wait(lambda: 'the disk of the server is full' in log(), 'and the owner is told')
    os.remove(b.srv + '/filler'), b.run('now', 'site')
    b.check(held()[0] == 4 and len(held()) == 2, 'with more space it works again')


def copied_key(b):
    """Someone took the key of a machine and makes backups with it."""
    blob(b.home + '/data/f.bin', 5, 1), b.setup()
    # Only this alarm: the disk of the computer that runs the tests may be almost full too.
    alarm = lambda m='m1': ''.join(re.findall('the key of .*?[)]', json.loads(b.run('now', 'site', '--json', machine=m).out)['notice'] or ''))
    b.check([alarm(), alarm()] == ['', ''], 'no alarm while there is one machine')
    proxy = Proxy(b)
    text = open(b.home + '/m1/link.toml').read()
    write(b.home + '/m1/link.toml', re.sub('127.0.0.1:[0-9]+', f'127.0.0.1:{b.address}', text))
    proxy.lose = b'/run/finish'
    p = b.agent('now', 'site', stderr=subprocess.PIPE)
    b.check(proxy.lost.wait(30), 'the answer is lost')
    p.kill(), p.wait()
    proxy.lose = None
    b.check(alarm() == '' and len(b.backups()) == 4, 'a lost answer is not an alarm')
    sh('cp', '-a', b.home + '/m1', b.home + '/thief')
    os.remove(b.home + '/thief/state/site.last')
    b.check('key of me.m1 (backup 4)' in alarm('thief'), 'a copy that does not know the last backup gives an alarm at once')
    b.admin('me.site/trust/me.m1')
    b.check('key of me.m1 (backup 5)' in alarm(), 'and so does the machine itself, after a backup that it did not make')
    b.kill_vault(), b.start_vault()
    b.check('key of me.m1' in alarm() and len(b.backups()) == 7, 'the alarm stays, also after a restart, and the backups go on')
    b.check('someone else may have the key of me.m1' in open(b.dir + '/vault.log').read(), 'the owner of the server is told')
    b.admin('me.site/trust/me.m1'), b.admin('me.site/trust/me.m1', 404)
    b.check(alarm() == '', 'until the owner says that all is well')


class Databases:
    """A MySQL or MariaDB server and a PostgreSQL server, both of the test user."""

    def __init__(self, b):
        self.b, self.servers = b, []
        self.mysql_socket, self.postgres_port = b.home + '/mysql.sock', b.port + 1000
        # Ubuntu lets the installed mysqld use only its own folders. That does not apply to a copy.
        mysqld = shutil.copy(shutil.which('mysqld', path='/usr/sbin:/usr/bin'), b.bin + '/test-mysqld')
        folder = ['--no-defaults', '--basedir=/usr', f'--datadir={b.home}/mysql', '--secure-file-priv=']
        if shutil.which('mariadb-install-db'):
            self.do('mariadb-install-db', *folder, '--auth-root-authentication-method=normal', '--skip-test-db')
        else:
            self.do(mysqld, *folder, '--initialize-insecure')
        self.start(mysqld, *folder, '--socket=' + self.mysql_socket, '--skip-networking')
        self.start_until(lambda: self.mysql('SELECT 1'))
        programs = sorted(glob.glob('/usr/lib/postgresql/*/bin'))[-1]
        write(b.home + '/pg-password', 'secret-admin')
        self.do(programs + '/initdb', '-D', b.home + '/postgres', '--auth=scram-sha-256', '--username=root', '--encoding=UTF8', '--locale=C', f'--pwfile={b.home}/pg-password')
        self.start(programs + '/postgres', '-D', b.home + '/postgres', '-k', b.home, '-h', '127.0.0.1', '-p', str(self.postgres_port))
        self.start_until(lambda: self.postgres('SELECT 1'))

    def do(self, *args, text=None):
        p = self.b.spawn(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        out = p.communicate(text)[0]
        assert p.returncode == 0, out[-2000:]
        return out

    def start(self, *args):
        self.servers.append(self.b.spawn(args, stdout=open(self.b.dir + '/databases.log', 'a'), stderr=subprocess.STDOUT))

    def start_until(self, ready):
        limit = time.time() + 60
        while True:
            try:
                return ready()
            except AssertionError:
                assert time.time() < limit and self.servers[-1].poll() is None, open(self.b.dir + '/databases.log').read()[-2000:]
                time.sleep(.2)

    def mysql(self, text, database='mysql'):
        return self.do('mysql', '--no-defaults', '--socket=' + self.mysql_socket, '--user=root', '--default-character-set=utf8mb4', '--batch', '--skip-column-names', database, text=text)

    def postgres(self, text, database='postgres'):
        address = f'host=127.0.0.1 port={self.postgres_port} user=root password=secret-admin dbname={database}'
        return self.do('psql', address, '--quiet', '--no-align', '--tuples-only', '--set=ON_ERROR_STOP=1', text=text)

    def stop(self):
        for server in self.servers:
            server.kill(), server.wait()


def databases(b):
    """MySQL, PostgreSQL and SQLite, while they are in use."""
    os.makedirs(b.home + '/data'), write(b.home + '/data/f.txt', 'files'), b.setup(init=False)
    d = Databases(b)
    try:
        use_databases(b, d)
    finally:
        d.stop()


def use_databases(b, d):
    folder, live, back = b.home + '/m1/', b.home + '/data/live.sqlite', b.home + '/back'
    d.mysql("""CREATE DATABASE shop; CREATE USER me@localhost IDENTIFIED BY 'secret-mysql'; GRANT ALL ON shop.* TO me@localhost; CREATE DATABASE copy;
        USE shop; CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR(99) CHARACTER SET utf8mb4, data LONGBLOB) ENGINE=InnoDB;
        INSERT INTO t VALUES (1, 'ăîșț 🎁', x'00ff27220a5c');
        CREATE DEFINER = me@localhost PROCEDURE p() SELECT 1; CREATE EVENT e ON SCHEDULE EVERY 1 DAY DO DELETE FROM t WHERE id = 0;""")
    for n in range(8):
        d.mysql(f'INSERT INTO t SELECT id + {1 << n}, name, REPEAT(MD5(id), 3000) FROM t;', 'shop')
    d.postgres("""CREATE ROLE me LOGIN PASSWORD 'secret-postgres'; CREATE DATABASE shop OWNER me; CREATE DATABASE copy;""")
    d.postgres("""SET ROLE me; CREATE TABLE t AS SELECT n AS id, 'ăîșț 🎁' AS name, repeat(md5(n::text), 1000) AS data FROM generate_series(1, 300) n;""", 'shop')
    for name, text in (('mysql.cnf', f'[client]\nuser=me\npassword=secret-mysql\nsocket={d.mysql_socket}\n'), ('pgpass', '*:*:*:me:secret-postgres\n')):
        write(folder + name, text), os.chown(folder + name, USER, USER), os.chmod(folder + name, 0o600)
    connect = lambda path=live: sqlite3.connect(path, timeout=30, isolation_level=None)
    c = connect()
    c.executescript("PRAGMA journal_mode = wal; CREATE TABLE pair (a, b); INSERT INTO pair VALUES (0, 0); CREATE TABLE t (id INTEGER PRIMARY KEY, data);")
    c.executemany('INSERT INTO t VALUES (?, ?)', ((n, os.urandom(4000)) for n in range(5000)))
    for end in ('', '-wal', '-shm'):
        os.chown(live + end, USER, USER)
    text = open(folder + 'config.toml').read()
    settings = f"""
[apps.site.databases.main]
type = "mysql"
database = "shop"
options_file = "mysql.cnf"
[apps.site.databases.stats]
type = "postgres"
database = "shop"
host = "127.0.0.1"
port = {d.postgres_port}
user = "me"
password_file = "pgpass"
[apps.site.databases.live]
type = "sqlite"
path = "{live}"
"""
    write(folder + 'config.toml', text + settings), b.run('init', 'site')

    stop, seen = threading.Event(), set()

    def write_all_the_time():
        c, n = connect(), 0
        while not stop.is_set():
            n += 1
            c.executescript(f'BEGIN; UPDATE pair SET a = {n}; UPDATE t SET data = randomblob(4000) WHERE id = {n % 5000}; DELETE FROM t WHERE id = 5000 - {n}; UPDATE pair SET b = {n}; COMMIT;')

    def watch_processes():
        while not stop.is_set():
            for path in glob.glob('/proc/[0-9]*/cmdline'):
                try:
                    seen.add(open(path).read())
                except OSError:
                    pass

    threads = [threading.Thread(target=f) for f in (write_all_the_time, watch_processes)]
    [t.start() for t in threads]
    b.run('now', 'site')
    stop.set(), [t.join() for t in threads]
    lines = '\n'.join(x for x in seen if b.home in x or 'dump' in x)
    b.check(all(x in lines for x in ('--defaults-file', 'pg_dump', 'dump-sqlite')) and 'secret' not in lines, 'other users of the machine see the dumps, but no password')
    b.check(not [f for f in os.listdir(folder + 'state/tmp')], 'there is no temporary file')

    b.run('restore', 'site', '--target', back)
    dumps = back + '/respaldo-databases/'
    b.check(sorted(os.listdir(dumps)) == ['live.sqlite', 'main.sql', 'stats.sql'], 'every database is in the backup')
    d.mysql(open(dumps + 'main.sql').read(), 'copy')
    both = [d.mysql("SELECT COUNT(*), SUM(CRC32(CONCAT(id, name, HEX(data)))) FROM t; SHOW TRIGGERS; SELECT ROUTINE_NAME FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = DATABASE(); SELECT EVENT_NAME FROM information_schema.EVENTS WHERE EVENT_SCHEMA = DATABASE();", x) for x in ('shop', 'copy')]
    b.check(both[0] == both[1] and both[0].split()[0] == '256' and both[0].split()[-2:] == ['p', 'e'], 'MySQL comes back into a new database')
    d.postgres(open(dumps + 'stats.sql').read(), 'copy')
    both = [d.postgres("SELECT count(*), md5(string_agg(t::text, '' ORDER BY id)) FROM t", x) for x in ('shop', 'copy')]
    b.check(both[0] == both[1] and both[0].startswith('300|'), 'PostgreSQL too')
    c = connect(dumps + 'live.sqlite')
    ok, (a, z) = c.execute('PRAGMA integrity_check').fetchone()[0], c.execute('SELECT * FROM pair').fetchone()
    b.check(ok == 'ok' and a == z > 0, f'SQLite is as it was at one moment, during {a} changes')
    b.check(sorted(os.listdir(back + b.home + '/data')) == ['f.txt'], 'the files of a database in use are not in the backup a second time')

    def fails(what, says):
        r = b.run('now', 'site', code=1)
        b.check(says in r.err and 'secret' not in r.err + r.out and len(b.backups()) == 1, what)

    write(b.bin + '/mysqldump', '#!/bin/sh\necho "CREATE TABLE half"\nexit 2\n'), os.chmod(b.bin + '/mysqldump', 0o755)
    fails('a dump that stops halfway is not a backup', 'the backup of the database main failed')
    os.remove(b.bin + '/mysqldump')
    write(folder + 'pgpass', '*:*:*:me:wrong\n')
    fails('nor is a refused password', 'the backup of the database stats failed')
    write(folder + 'pgpass', '*:*:*:me:secret-postgres\n')
    os.rename(live, live + '.gone')
    fails('nor is a missing database', 'the backup of the database live failed')
    os.rename(live + '.gone', live)
    b.run('now', 'site')
    b.check(len(b.backups()) == 2, 'and the next backup works again')
    os.chmod(folder + 'pgpass', 0o644)
    b.check('chmod 600' in b.run('now', 'site', code=1).err, 'a password that others can read is refused')

    shop = open(b.home + '/m2/config.toml').read()
    write(b.home + '/m2/config.toml', re.sub('paths = .*', '', shop) + f'[apps.shop.databases.live]\ntype = "sqlite"\npath = "{live}"\n')
    b.run('init', 'shop', machine='m2'), b.run('now', 'shop', machine='m2'), b.run('restore', 'shop', '--target', b.home + '/back2', machine='m2')
    b.check(os.listdir(b.home + '/back2') == ['respaldo-databases'], 'an app can also be only databases')


def schedule(b):
    """What the program does by itself: ignore files, backups from cron, and checks."""
    data, config, state = b.home + '/data', b.home + '/m1/config.toml', b.home + '/m1/state/site.schedule'
    kept = ['.env', '.git/config', '.gitignore', '.respaldoignore', 'app/[1]/5', 'app/cache/2', 'app/keep.log', 'app/storage/logs/3']
    for path in kept + ['cache/1', 'app/x.log', 'storage/logs/4']:
        os.makedirs(os.path.dirname(f'{data}/{path}'), exist_ok=True), write(f'{data}/{path}', 'x')
    write(data + '/.respaldoignore', '# comment\n/cache/\n*.log\n!keep.log\nstorage/logs\n'), write(data + '/.gitignore', '.env\n')
    b.setup()
    in_12_hours = time.strftime('%H:%M', time.localtime(time.time() + 12 * 3600))  # so that nothing gets due during the test
    text = open(config).read().replace('[apps.site]', f'[apps.site]\nat = ["{in_12_hours}"]')
    write(config, text)

    r = b.run('doctor', code=1)
    b.check(r.out.count('FAIL') == 1 and 'FAIL  cron' in r.out, 'doctor finds that only cron is missing')
    line = r.out.splitlines()[-1]
    b.check(line.startswith('*/5 * * * * '), 'and gives the line for it')

    def cron():
        """What cron does with the line."""
        p = b.spawn(['sh', '-c', line.split(' ', 5)[5].replace('\\%', '%')])
        return p.wait(60)

    def since(**changes):
        """As if some time had passed."""
        write(state, json.dumps({'done': 0, 'tried': 0, 'failures': 0, 'running': False, **changes}))

    b.check('no backups yet' in b.run('status', code=1).out, 'status says that there is no backup')
    b.check(cron() == 0 and len(b.backups()) == 1, 'cron makes the first one')
    b.check(cron() == 0 and len(b.backups()) == 1, 'and no other one before its time')
    b.check(b.run('doctor').out.count('FAIL') == 0 and open(b.home + '/m1/state/cron.log').read() == '', 'now doctor finds nothing')
    status = json.loads(b.run('status', '--json').out)[0]
    in_time = 11 * 3600 < status['next'] - time.time() < 12.5 * 3600
    b.check(status['backup'] == 1 and in_time and not status['late'], 'status knows the last and the next backup')
    b.run('restore', 'site', '--target', b.home + '/back')
    root = b.home + '/back' + data
    files = sorted(os.path.relpath(os.path.join(d, f), root) for d, _, names in os.walk(root) for f in names)
    b.check(files == kept, f'.respaldoignore is respected and .gitignore is not: {files if files != kept else ""}')

    now = int(time.time())
    since(done=now - 2 * 86400)
    b.check('(late)' in b.run('status', code=1).out, 'after two days without the machine, status says that a backup is late')
    with open(b.home + '/m1/state/respaldo.tick') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        b.check(cron() == 0 and len(b.backups()) == 1, 'cron does not start a second one while one is running')
        since(done=now - 2 * 86400, tried=now, failures=1, running=True)
        b.check('are being made now' in b.run('status').out, 'and status does not call that late')
        since(done=now - 2 * 86400, tried=now - 86401, failures=1, running=True)
        b.check('(late)' in b.run('status', code=1).out, 'unless it hangs since yesterday')
    b.check(cron() == 0 and len(b.backups()) == 2, 'cron makes up for it')

    write(config, text + '[apps.site.databases.gone]\ntype = "sqlite"\npath = "/gone.sqlite"\n')
    since(done=now - 2 * 86400)
    b.check(cron() == 1 and cron() == 0 and 'failed 1 times' in b.run('status', code=1).out, 'one that fails is not tried again at once')
    b.check('cannot open /gone.sqlite' in open(b.home + '/m1/state/respaldo.log').read(), 'the log says why')
    since(done=now - 2 * 86400, tried=now - 15 * 60, failures=1)
    b.check(cron() == 1 and json.load(open(state))['failures'] == 2, 'but after 15 minutes')
    b.check('cannot open /gone.sqlite' in b.run('doctor', code=1).out, 'doctor finds it too')
    write(config, text), b.run('now', 'site')
    b.check(cron() == 0 and len(b.backups()) == 3 and 'failed' not in b.run('status').out, 'a good backup by hand counts too')

    write(data + '/closed', ''), os.chmod(data + '/closed', 0), b.run('now', 'site', code=3)
    b.check('some files could not be read' in b.run('status', code=1).out, 'status tells about files that could not be read')
    os.remove(data + '/closed'), os.chmod(b.home + '/m1/passwords/site', 0o644), since(done=now - 2 * 86400)
    b.check(cron() == 1 and 'chmod 600' in open(b.home + '/m1/state/respaldo.log').read(), 'a password that others can read stops only its own app')
    os.chmod(b.home + '/m1/passwords/site', 0o600), write(config, 'x')
    b.check(cron() == 1 and 'cannot parse' in open(b.home + '/m1/state/cron.log').read(), 'and a configuration with a mistake leaves its reason in cron.log')
    write(config, text), b.run('now', 'site')

    os.chmod(b.bin + '/restic', 0o644)
    b.check('FAIL  restic' in b.run('doctor', code=1).out, 'doctor finds a folder where no program may run')
    os.chmod(b.bin + '/restic', 0o755), b.kill_vault()
    t = time.time()
    b.check('does not answer' in b.run('doctor', code=1).out and time.time() - t < 30, 'and a server that is down')
    b.start_vault()


def full_disk(b):
    """Almost no free space, 1 GB of memory, no root."""
    data = 1500
    b.small_disk(b.home, 2700)
    [blob(f'{b.home}/data/{i}.bin', data // 10, i) for i in range(10)], b.setup()
    free = lambda: shutil.disk_usage(b.home).free
    limit = MemoryLimit(b.name, 1 << 30)
    leave_free(b.home, 80)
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
    limit.remove()
    os.remove(b.home + '/filler'), leave_free(b.home, 40)
    r = b.run('now', 'site', code=1)
    b.check('at least 70 MB' in r.err, 'with 40 MB free it refuses, and says why')
    os.remove(b.home + '/filler')
    with open('/dev/full', 'w') as full:
        b.check(b.agent('now', 'site', stdout=full, stderr=full).wait() == 0, 'a good backup counts as good, even if there is no space for the log')


def full_server(b):
    """The server runs out of space. The machine hears about it at once, and nothing is lost."""
    b.small_disk(b.srv, 400)
    blob(b.home + '/data/old.bin', 50, 1), b.setup(), b.run('now', 'site')
    blob(b.home + '/data/new.bin', 200, 2)
    leave_free(b.srv, 100)
    t = time.time()
    r = b.run('now', 'site', code=1)
    b.check('the server is out of space' in r.err and time.time() - t < 30, f'it stops after {time.time() - t:.0f} s, and says why')
    b.check(len(b.backups()) == 1, 'the earlier backup is still there')
    os.remove(b.srv + '/filler')
    b.run('now', 'site')
    b.check(len(b.backups()) == 2, 'with more space the next backup works')
    leave_free(b.srv, 3), b.ask('POST', '/me.site/run/begin', BEGIN)
    answers = []
    for size in range(2 * MB, 4 * MB, 64 << 10):  # one of them fails only with its last bytes
        piece = os.urandom(size)
        name = hashlib.sha256(piece).hexdigest()
        path = f'{b.srv}/apps/me.site/data/{name[:2]}/{name}'
        answers.append((b.ask('POST', f'/me.site/data/{name}', piece), os.path.exists(path) and os.path.getsize(path) == size))
        os.path.exists(path) and os.remove(path)
    b.check(set(answers) == {(200, True), (507, False)}, 'a piece is stored completely or refused, whatever the free space')
    os.remove(b.srv + '/filler')


def slow_connection(b):
    """An upload of 800 kbit/s, where one piece takes longer than a minute."""
    proxy = Proxy(b, rate=100_000)
    blob(b.home + '/data/f.bin', 8, 1), b.setup()
    t = time.time()
    b.run('now', 'site')
    b.check(time.time() - t > 70 and proxy.sent < 9 * MB, f'done in {time.time() - t:.0f} s, with {proxy.sent / MB:.1f} MB sent for 8 MB of data')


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
    b.check([(x['backup'], x['label'], x['machine']) for x in b.backups()] == [(1, 'before deploy', 'me.m1')], 'the label is saved')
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
    b.check('no backup 7' in b.run('restore', 'site', '7', '--target', b.home + '/none', code=1).err and not os.path.exists(b.home + '/none'), 'a number that does not exist is refused')
    before = b.stored()
    with open(data + '/big.bin', 'r+b') as f:
        f.seek(300 * MB + 123), f.write(random.randbytes(MB))
    b.run('now', 'site')
    b.check(b.stored() - before < 12 * MB, f'1 MB changed in a file of 700 MB: sent {(b.stored() - before) / MB:.1f} MB')
    before, t = b.stored(), time.time()
    b.run('now', 'site')
    b.run('restore', 'site', '1', '--target', b.home + '/first')
    b.check(manifest(b.home + '/first' + data) == want, 'the first backup can still be restored by its number')
    b.check(b.stored() - before < MB, f'nothing changed: sent {(b.stored() - before) // 1024} KB in {time.time() - t:.1f} s')


def linking(b):
    """A new machine is let in by its owner, and what it may do then."""
    b.setup(apps=(('m1', 'site'),)), os.makedirs(b.home + '/data'), write(b.home + '/data/f.txt', 'x'), b.run('now', 'site')
    b.new_machine('m2', f'[apps.shop]\npaths = ["{b.home}/data"]\n')
    b.check('not linked' in b.run('now', 'shop', code=1, machine='m2').err, 'a machine that is not linked says so')

    def show_code(*args):
        p, text = b.agent('link', f'http://127.0.0.1:{b.port}', *args, machine='m2', stdout=subprocess.PIPE), ''
        while text.count('    ') < 2:
            text += p.stdout.readline()
        return p, *re.findall('^    (.*)$', text, re.M)
    p, code, fingerprint = show_code()
    p.kill(), p.wait()
    p, again, _ = show_code()
    b.check(re.fullmatch('[B-Z2-9]{4}-[B-Z2-9]{4}', code) and again == code, 'it shows a code, and the same one after an interruption')
    link = 'links/' + code.replace('-', '')
    b.check(b.owner('GET', link)['fingerprint'] == fingerprint, 'the owner sees the same key as the machine')
    b.owner('GET', 'links/BBBBBBBB', code=404), b.owner('POST', 'links/BBBBBBBB', {'machine': 'me.m2'}, code=404)
    b.owner('POST', link, {'machine': 'you.m2', 'apps': ['me.site']}, code=400), b.owner('POST', link, {'machine': 'me.m2', 'apps': ['me.none']}, code=404)
    b.check(p.poll() is None, 'a wrong code, an app of another account or an unknown one lets nobody in')
    b.owner('POST', link, {'machine': 'me.m2'})
    b.check(p.wait(20) == 0, 'the owner types the code, and the machine is linked'), b.owner('GET', link, code=404)
    b.check('--again' in b.run('link', f'http://127.0.0.1:{b.port}', machine='m2', code=1).err, 'it is not linked again by mistake')
    b.check('respaldo init' in b.run('now', 'shop', machine='m2', code=1).err, 'an app that the server does not have yet needs an init')

    b.run('init', 'shop', machine='m2'), b.run('now', 'shop', machine='m2')
    b.check(b.ask('POST', '/you.shop/', machine='m2') == 403 and b.ask('POST', '/plain/', machine='m2') == 403, 'it cannot add an app to another account')
    b.check(b.ask('GET', '/me.site/access', machine='m2') == 403, 'and does not get the password of an app that it may not use')
    b.new_machine('m3', f'[apps.site]\npaths = ["{b.home}/data"]\n')
    b.check('may not use this app' in (b.link('m3'), b.run('init', 'site', machine='m3', code=1))[1].err, 'an app that is already there needs the permission of the owner')
    token = b.owner('POST', 'tokens', {'machine': 'me.m4'})['token']
    b.new_machine('m4'), b.new_machine('m5')
    use = lambda machine, code: b.run('link', f'http://127.0.0.1:{b.port}', '--token', token, machine=machine, code=code)
    b.check('already used' in (use('m4', 0), use('m5', 1))[1].err, 'a token works once')

    old = open(b.home + '/m1/machine.key').read()
    shutil.rmtree(b.home + '/m1/passwords'), b.link('m1', '--again', apps=['me.site']), b.run('init', 'site')
    b.check(open(b.home + '/m1/machine.key').read() != old and b.backups()[0]['verified'], 'a machine that is linked again gets a new key, and still recognizes its backups')
    r = b.run('now', 'site', '--json')
    b.check('someone else' not in str(json.loads(r.out)['notice']), 'and that is not taken for a copied key')
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey as Key
    b.check(b.ask('GET', '/me.site/config', key=Key.from_private_bytes(bytes.fromhex(old))) == 403, 'its old key does not work any more')
    folder = b.home + '/m1/'
    os.rename(folder + 'machine.key', folder + 'new.key'), write(folder + 'machine.key', old), os.chmod(folder + 'machine.key', 0o600), sh('chown', '-R', f'{USER}:{USER}', folder)
    b.run('link', f'http://127.0.0.1:{b.port}'), b.run('now', 'site')
    b.check(True, 'a link that stopped just before its end goes on')
    shutil.rmtree(b.home + '/m1'), b.new_machine('m1', f'[apps.site]\npaths = ["{b.home}/data"]\n'), b.link('m1'), b.run('init', 'site')
    b.run('restore', 'site', '--target', b.home + '/back')
    b.check(open(f'{b.home}/back{b.home}/data/f.txt').read() == 'x', 'a machine that lost everything still has its apps, and restores its backup')
    b.check('someone else' not in str(json.loads(b.run('now', 'site', '--json').out)['notice']), 'and its next backup is no alarm either')

    def knock(address):
        key = Key.generate()
        name, body = key.public_key().public_bytes_raw().hex(), json.dumps({'name': 'web', 'system': 'linux', 'token': None}).encode()
        return b.ask('POST', '/-/link', body, key=key, name=name, headers=[('x-forwarded-for', address), ('x-forwarded-for', '6.6.6.6')])
    b.check([knock(f'10.0.0.{n}') for n in range(6)] == [200] * 5 + [503], 'a stranger with many invented addresses cannot take all the places')
    b.new_machine('m6')
    start, r = time.time(), b.run('link', 'http://127.0.0.1:1', machine='m6', code=1)
    b.check('does not answer: ' in r.err and time.time() - start < 40, 'a wrong address is told soon')

    b.owner('DELETE', 'machines/me.m2')
    b.check('was removed' in b.run('now', 'shop', code=1, machine='m2').err, 'a machine that the owner removes can do nothing')
    b.kill_vault(), os.rename(b.dir + '/secrets/server.key', b.dir + '/server.key')
    r = subprocess.run(b.vault_command(), capture_output=True, text=True, timeout=20)
    b.check(r.returncode == 1 and 'server.key is missing' in r.stderr, 'the vault does not start without its key')
    write(b.dir + '/secrets/server.key', '7' * 64), b.start_vault()
    backups, p = len(b.owner('GET', 'me.site')), b.agent('now', 'site', stderr=subprocess.PIPE)
    time.sleep(3)
    b.check(p.poll() is None and len(b.owner('GET', 'me.site')) == backups, 'a server with another key gets no backup'), p.kill(), p.wait()
    b.check('does not answer' in b.run('status', code=1).out, 'and is not believed')
    b.kill_vault(), os.rename(b.dir + '/server.key', b.dir + '/secrets/server.key'), b.start_vault(), b.run('now', 'site')
    codes = [b.ask('POST', f'/me.x{n}/') for n in range(203)]
    known = len(json.load(open(b.dir + '/secrets/vault.json'))['apps'])
    b.check(codes[-4:] == [409] * 4 and known == 200 == len(os.listdir(b.dir + '/secrets/passwords')), 'a machine cannot fill the server with apps')


def panel(b):
    """What the owner changes while everything goes on."""
    blob(b.home + '/data/f.bin', 5, 1), b.setup(), b.run('now', 'site')
    cron = lambda code=0: b.run('tick', code=code)
    choice = lambda **changes: {'retention': None, 'limit_mb': None, 'at': [], **changes}
    book = lambda: json.load(open(b.srv + '/state/me.site.json'))
    view = lambda: next(app for app in b.owner('GET', 'overview?account=me')['apps'] if app['id'] == 'me.site')
    b.check('crontab -e' in b.run('doctor', code=1).out and 'crontab -e' in b.run('schedule', 'site', '03:00').err, 'without cron doctor and schedule say what is missing')
    b.run('schedule', 'site'), cron(), b.check(len(b.backups()) == 1, 'without a schedule cron makes no backup'), b.run('doctor')
    asked = lambda: view()['backups']['asked']
    b.owner('POST', 'me.site/now')
    b.ask('POST', '/me.site/run/begin', b'{"last": [1]}')
    b.check(asked() == ['me.m1'], 'the owner asks for a backup, and one that is cut short is not enough')
    cron(), cron()
    b.check(len(b.backups()) == 2 and asked() == [], 'cron makes it once')
    in_12_hours, now = (time.strftime('%H:%M', time.localtime(time.time() + h * 3600)) for h in (12, 0))
    b.owner('PUT', 'me.site', choice(at=[in_12_hours])), cron()
    machine = lambda: next(m for m in b.owner('GET', 'overview')['machines'] if m['id'] == 'me.m1')
    status = lambda: json.loads(b.run('status', '--json', code=None).out)[0]
    b.check(status()['next'], 'the schedule of the panel arrives at the machine')
    cron()
    report = machine()['report']['apps']['me.site']
    b.check(report['next'] == status()['next'] and report['paths'] == [b.home + '/data'], 'and the panel sees what the machine backs up, and when')
    told = b.srv + '/state/me.m1.report'
    os.utime(told, (1000, 1000)), b.check(machine()['reported_ms'] == 1_000_000, 'and how long ago cron ran there')
    cron(), b.check(time.time() * 1000 - machine()['reported_ms'] < 60_000, 'also when nothing is different')
    kit = b.owner('GET', 'me.site/kit')
    b.check(kit['password'] == open(b.dir + '/secrets/passwords/me.site').read() and list(kit['trust']) == ['me.m1'], 'the owner can keep what opens the backups')
    b.wait(lambda: all((x['size'] or 0) > 1 << 20 for x in b.owner('GET', 'me.site')), 'the panel sees how large each backup is')
    sent = [x['added'] for x in b.owner('GET', 'me.site')]
    b.check(sent[0] > 1 << 20 and sent[1] < 1 << 16, 'and that only the first one had to send everything')
    b.run('schedule', 'site', '03:00', '15:00')
    b.check(view()['backups']['choice']['at'] == ['03:00', '15:00'], 'the machine can change its schedule too')
    b.check('not a time' in b.run('schedule', 'site', '25:00', code=2).err, 'a wrong time is refused')
    b.owner('POST', 'me.site/now'), cron(), b.kill_vault()
    r = cron(None)
    b.check('last known schedule' in r.err and r.returncode == 0 and len(book()['backups']) == 3, 'without the server the last schedule goes on, and what the owner asked for is not done twice'), b.start_vault()

    for n in range(4, 6):
        b.run('now', 'site')
    one_a_day = book()
    for days, backup in enumerate(reversed(one_a_day['backups'])):
        backup['time_ms'] -= days * 24 * 3600 * 1000
    b.kill_vault(), write(b.srv + '/state/me.site.json', json.dumps(one_a_day)), b.start_vault()
    b.check(one_a_day['hold_ms'] == 0, 'nothing is held')
    keep_one = {'daily': 1, 'weekly': 0, 'monthly': 0}
    b.check(b.owner('GET', 'me.site/preview?daily=1&weekly=0&monthly=0') == [1, 3], 'the owner sees first what a shorter retention removes')
    b.owner('PUT', 'me.site', choice(limit_mb=1, retention=keep_one))
    b.wait(lambda: [x['number'] for x in book()['backups'] if x['trashed']] == [1, 3], 'with a shorter retention and a low limit the older ones go to the trash')
    time.sleep(25)  # the vault deletes nothing in its first 20 seconds
    b.owner('PUT', 'me.site', choice(limit_mb=1, retention=keep_one)), time.sleep(2)
    b.check(len(book()['backups']) == 5 and book()['hold_ms'] > 0, 'but nothing is deleted for 7 days')
    b.owner('PUT', 'me.site', choice()), b.wait(lambda: not any(x['trashed'] for x in book()['backups']), 'so the owner can still undo it')
    b.owner('PUT', 'me.site', choice(limit_mb=2**44)), b.check(b.owner('GET', 'me.site/space')['space']['limit'] > 1 << 60, 'a huge limit is no small one')
    b.owner('PUT', 'accounts/me', 1)
    b.check('account' in b.run('now', 'site', code=1).err, 'above the limit of the account no new backup starts')
    blob(b.home + '/more/f.bin', 30, 2), b.new_machine('m3', f'[apps.extra]\npaths = ["{b.home}/more"]\n'), b.link('m3')
    b.owner('PUT', 'accounts/me', 10), b.run('init', 'extra', machine='m3')
    b.check('account' in b.run('now', 'extra', code=1, machine='m3').err, 'and a new app counts from its first piece')
    b.owner('PUT', 'accounts/me', None), b.run('now', 'site')
    before = book()
    long = [{**before['backups'][-1], 'proof': {**before['backups'][-1]['proof'], 'body': json.dumps({**json.loads(before['backups'][-1]['proof']['body']), 'more': 'x' * 60000})}}] * 600
    change_file(b, b.srv + '/state/me.site.json', backups=long)
    b.check('too many backups' in b.run('now', 'site', code=1).err, 'an account cannot fill the memory of the server')
    change_file(b, b.srv + '/state/me.site.json', **before)

    b.owner('DELETE', 'me.site')
    b.check('was removed' in b.run('now', 'site', code=1).err and len(book()['backups']) == 6, 'an app that the owner removes is closed, and still there')
    b.owner('POST', 'me.site/back'), b.run('now', 'site')
    b.check(len(b.backups()) == 7, 'it can be brought back')
    b.run('init', 'shop', machine='m2'), b.run('now', 'shop', machine='m2'), b.owner('DELETE', 'me.shop')
    b.kill_vault()
    path = b.srv + '/state/me.shop.json'
    write(path, json.dumps({**json.load(open(path)), 'removed_ms': 7 * 24 * 3600 * 1000})), b.start_vault()
    broken = b.dir + '/secrets/vault.json.new'  # the next change of the settings fails
    b.kill_vault(), os.mkdir(broken), b.start_vault()
    b.wait(lambda: 'me.shop: cannot delete it' in open(b.dir + '/vault.log').read(), 'when a removed app cannot be deleted, it is said')
    b.owner('POST', 'me.shop/back', code=409), os.rmdir(broken), b.kill_vault(), b.start_vault()
    gone = lambda: not any(os.path.exists(x) for x in (path, b.srv + '/apps/me.shop', b.dir + '/secrets/passwords/me.shop'))
    b.wait(gone, 'after 7 days everything of a removed app is deleted, and only of that one')
    b.check('me.shop' not in open(b.dir + '/secrets/vault.json').read() and len(b.backups()) == 7, 'the vault forgets it')
    b.kill_vault(), b.start_vault(), b.run('init', 'shop', machine='m2'), b.run('now', 'shop', machine='m2')


def files(b):
    """The owner looks into the backups, and downloads from them."""
    data = b.home + '/data/'
    blob(data + 'big.bin', 12, 1), os.makedirs(data + 'empty'), os.makedirs(data + 'www/ăî 日'), write(data + 'www/ăî 日/a%b_c.txt', 'one'), write(data + 'www/page.html', '<script>alert(1)</script>')
    os.symlink('../../outside', data + 'www/link'), os.chmod(data + 'www/page.html', 0o640), os.utime(data + 'www/page.html', (1e9, 1e9)), write(data + 'gone.txt', 'x' * 1000)
    # Names that are no text, and one that a Windows program could take for a path.
    odd = os.fsencode(data) + b'odd/'
    os.makedirs(odd), os.makedirs(data + 'few'), [write(data + f'few/{n}', 'x' * n * 1000) for n in range(9)]
    for name in (b'caf\xe9', b'caf\xe8', b'..\\evil'):
        write(odd + name, name.hex())
    b.setup(apps=(('m1', 'site'),))
    with open(b.home + '/m1/config.toml', 'a') as config:
        config.write(f'[apps.site.databases.shop]\ntype = "sqlite"\npath = "{b.home}/shop.sqlite"\n')
    with sqlite3.connect(b.home + '/shop.sqlite') as db:
        db.execute('CREATE TABLE t (x)')
    sh('chown', '-R', f'{USER}:{USER}', b.home), b.run('now', 'site')
    write(data + 'www/ăî 日/a%b_c.txt', 'three'), os.remove(data + 'gone.txt'), write(data + 'new.txt', 'new'), b.run('now', 'site')
    query = lambda what, **values: b.owner('GET', f'me.site/{what}?{urllib.parse.urlencode(values)}')
    made = lambda: os.path.exists(b.dir + '/secrets/catalogue/me.site') and open(b.dir + '/secrets/catalogue/me.site', 'rb').read(7) != b'damaged'

    def ready(number):
        try:
            return made() and any(x['last'] == number for x in query('find', text='new.txt'))
        except SystemExit:
            return False  # the file is there, and its tables not yet
    b.wait(lambda: ready(2), 'the list of files is made after the backup')
    names = lambda number, path: [x['name'] for x in query(f'{number}/files', path=path)]
    b.check(names(1, data[:-1]) == ['empty', 'few', 'odd', 'www', 'big.bin', 'gone.txt'] and names(2, data[:-1]) == ['empty', 'few', 'odd', 'www', 'big.bin', 'new.txt'], 'each backup shows its own files')
    b.check(names(1, data + 'www') == ['ăî 日', 'link', 'page.html'], 'names in every language are right')
    b.check([(x['name'], x['versions'], x['size']) for x in query('find', text='B_C')] == [('a%b_c.txt', 2, 5)], 'a search goes through all backups')
    b.check([x['size'] for x in query('versions', machine='me.m1', path=data + 'www/ăî 日/a%b_c.txt')] == [3, 5], 'a file shows its versions')
    changes = [(x['name'], x['change']) for x in query('1/compare/2')]
    b.check(sorted(x for x in changes if x[0] != 'shop.sqlite') == [('a%b_c.txt', 'changed'), ('gone.txt', 'removed'), ('new.txt', 'added')], 'two backups can be compared')

    def get(format, *paths, part='files', number=1, headers={}, code=200):
        places = [{'part': part, 'path': path} for path in paths]
        ticket = b.owner('POST', f'me.site/{number}/ticket', {'format': format, 'places': places}, code=code)
        return fetch(ticket['ticket'], headers) if code == 200 else None

    def fetch(ticket, headers={}):
        c = http.client.HTTPConnection('127.0.0.1', b.port, timeout=60)
        c.request('GET', f'/-/files/{ticket}/x', headers=headers)
        r = c.getresponse()
        r.content = r.read()
        return r
    whole = open(data + 'big.bin', 'rb').read()
    r = get('file', data + 'big.bin')
    b.check(r.content == whole and r.getheader('content-length') == str(len(whole)), 'a file is downloaded')
    r = get('file', data + 'big.bin', headers={'range': 'bytes=5000000-'})
    b.check((r.status, r.content == whole[5_000_000:], r.getheader('content-range')) == (206, True, f'bytes 5000000-{len(whole) - 1}/{len(whole)}'), 'and goes on after an interruption')
    r = get('view', data + 'www/page.html')
    b.check(r.content == b'<script>alert(1)</script>' and r.getheader('content-type').startswith('text/plain') and 'sandbox' in r.getheader('content-security-policy') and r.getheader('x-content-type-options') == 'nosniff', 'a page is only shown as text')
    get('view', data + 'big.bin', code=413), get('file', data + 'www', code=400), get('file', data + 'none', code=404), get('zip', code=400), get('tar', '/', part='other', code=404), get('file', data + 'www/link', code=400)
    b.check(fetch('0' * 64).status == 404, 'without a ticket there is nothing')
    get('file', data + 'odd/caf\ufffd', code=400), b.owner('GET', f'me.site/{2 ** 63}/files?path=/', code=404)
    archive = zipfile.ZipFile(io.BytesIO(get('zip', data + 'odd').content))
    b.check(sorted(archive.namelist()) == ['odd/', 'odd/..%5Cevil', 'odd/caf%E8', 'odd/caf%E9'] and archive.read('odd/caf%E9') == b'636166e9', 'names that are no text are not lost in a ZIP')
    archive = tarfile.open(fileobj=io.BytesIO(get('tar', data + 'odd').content), errors='surrogateescape')
    b.check(sorted(os.fsencode(x.name) for x in archive)[1:] == [b'odd/..\\evil', b'odd/caf\xe8', b'odd/caf\xe9'], 'and are the same in a TAR')
    b.check(all(oct(os.stat(b.dir + path).st_mode & 0o077) == '0o0' for path in ('/secrets/catalogue', '/secrets/catalogue/me.site')), 'the list of files is private')

    archive = tarfile.open(fileobj=io.BytesIO(get('tar', data + 'www', data + 'empty', data + 'gone.txt').content))
    names = sorted(x.name for x in archive)
    b.check(names == ['empty', 'gone.txt', 'www', 'www/link', 'www/page.html', 'www/ăî 日', 'www/ăî 日/a%b_c.txt'], f'chosen files and folders are one archive')
    page = archive.getmember('www/page.html')
    b.check((page.mode & 0o777, page.mtime) == (0o640, 1e9) and archive.extractfile('www/ăî 日/a%b_c.txt').read() == b'one' and archive.getmember('www/link').linkname == '../../outside', 'with permissions, times and links')
    archive = zipfile.ZipFile(io.BytesIO(get('zip', data + 'www', data + 'www/page.html', data + 'big.bin', data + 'big.bin').content))
    b.check(archive.getinfo('www/page.html').date_time == (2001, 9, 9, 1, 46, 40), 'also with times')
    b.check(archive.testzip() is None and archive.read('big.bin') == whole and archive.read('www/ăî 日/a%b_c.txt') == b'one' and 'www/ăî 日/' in archive.namelist(), 'or a ZIP')
    archive = tarfile.open(fileobj=io.BytesIO(get('tar', *(data + f'few/{n}' for n in range(2, 8)), data + 'gone.txt').content))
    b.check([(x.name, x.size) for x in archive] == [('gone.txt', 1000), *((f'few/{n}', n * 1000) for n in range(2, 8))], 'many files of a folder come at once, and nothing else from it')
    archive = zipfile.ZipFile(io.BytesIO(get('zip', *(data + f'few/{n}' for n in range(2, 8))).content))
    b.check(archive.namelist() == [str(n) for n in range(2, 8)], 'without a folder that they all share')
    dump = get('tar', '/shop.sqlite', part='shop')
    b.check(b'SQLite format 3' in dump.content, 'a database is downloaded too')

    slow = [socket.create_connection(('127.0.0.1', b.port)) for _ in range(4)]
    ticket = b.owner('POST', 'me.site/1/ticket', {'format': 'file', 'places': [{'part': 'files', 'path': data + 'big.bin'}]})['ticket']
    for c in slow:
        c.sendall(f'GET /-/files/{ticket}/x HTTP/1.1\r\nhost: x\r\n\r\n'.encode()), c.recv(100)
    b.check(fetch(ticket).status == 503, 'one account cannot use all of the server')
    for c in slow:
        c.close()
    b.wait(lambda: fetch(ticket).content == whole, 'and browsers that are gone do not count')

    c = socket.create_connection(('127.0.0.1', b.port))
    ticket = b.owner('POST', 'me.site/1/ticket', {'format': 'file', 'places': [{'part': 'files', 'path': data + 'big.bin'}]})['ticket']
    c.sendall(f'GET /-/files/{ticket}/x HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n'.encode())
    got = c.recv(1000)
    b.owner('POST', 'me.site/1/trash'), b.owner('POST', 'me.site/1/delete'), time.sleep(3)
    b.check(len(b.restic_snapshots()) == 4, 'nothing is deleted while somebody downloads')
    while more := c.recv(1 << 20):
        got += more
    b.check(got.endswith(whole[-1000:]), 'so the download ends well')
    b.kill_vault(), b.start_vault(), b.wait(lambda: len(b.restic_snapshots()) == 2, 'then it goes')
    b.wait(lambda: not query('find', text='gone.txt'), 'and its files are not found any more')
    b.kill_vault(), write(b.dir + '/secrets/catalogue/me.site', 'damaged' * 1000), b.start_vault(), b.run('now', 'site')
    b.wait(lambda: ready(3), 'a damaged list is made again')
    pack = max(glob.glob(b.srv + '/apps/me.site/data/*/*'), key=os.path.getsize)
    os.chmod(pack, 0o600), os.rename(pack, b.dir + '/pack')
    try:
        cut = len(get('file', data + 'big.bin', number=3).content) < len(whole)
    except (http.client.IncompleteRead, ConnectionError):
        cut = True
    b.check(cut, 'when data is missing the download breaks off, and does not look complete'), os.rename(b.dir + '/pack', pack)


def uploads(b):
    """The owner uploads files in the browser. The connection, the vault and the disk fail in between."""
    piece, archives = 32 << 20, 'me.archives'
    b.app = archives
    b.setup(apps=(('m1', 'archives'),), limit_mb=200)
    folder = b.dir + '/upload/'
    os.makedirs(folder + 'photos'), blob(folder + 'game.pkg', 300, 1), write(folder + 'photos/ăî 日.jpg', 'photo'), write(folder + 'photos/empty', '')
    paths, time_ms = ['photos/ăî 日.jpg', 'game.pkg', 'photos/empty'], 1_500_000_000_000
    files = [{'path': path, 'size': os.path.getsize(folder + path), 'time_ms': time_ms} for path in paths]
    start = lambda files, label='PS5', app=archives, code=200: b.owner('POST', app + '/uploads', {'label': label, 'files': files}, code=code)
    # A piece belongs to one file, and files without content have none.
    pieces = [open(folder + paths[0], 'rb').read()] + [open(folder + paths[1], 'rb').read()[at:at + piece] for at in range(0, 300 << 20, piece)]

    def send(ticket, number, content, digest=None):
        c = http.client.HTTPConnection('127.0.0.1', b.port, timeout=60)
        try:
            c.request('PUT', f'/-/uploads/{ticket}/{number}', content, {'x-respaldo-body': digest or hashlib.sha256(content).hexdigest()})
        except ConnectionError:
            pass  # the vault says no before it has read everything
        try:
            return c.getresponse().status
        except (ConnectionError, http.client.HTTPException):
            return None

    def show(ticket):
        c = http.client.HTTPConnection('127.0.0.1', b.port, timeout=60)
        c.request('GET', '/-/uploads/' + ticket)
        r = c.getresponse()
        return json.loads(r.read()) if r.status == 200 else r.status

    for bad in ([], [{'path': '../x', 'size': 1, 'time_ms': 0}], [files[0], files[0]], [files[0], {**files[0], 'path': 'photos'}]):
        start(bad, code=400)
    start(files, app='me.site', code=400), start(files, label='a,b', code=400), start([{**files[0], 'size': 1 << 60}], code=507)
    b.check(True, 'names that leave the folder, or do not fit on the disk, are refused')
    b.owner('GET', archives, code=404)
    upload = start(files)['id']
    allow = lambda id=upload: b.owner('POST', f'{archives}/uploads/{id}/ticket')['ticket']
    ticket = allow()
    # A machine that stopped in the middle of `respaldo init` has left this.
    os.makedirs(f'{b.srv}/apps/{archives}/keys'), write(f'{b.srv}/apps/{archives}/keys/' + '0' * 64, '')
    b.check(all(os.stat(b.srv + path).st_mode & 0o077 == 0 for path in ('/archives', '/archives/' + upload)), 'nobody else on the server can see it')
    b.check(len(pieces) == 11 and show(ticket) == {'piece_size': piece, 'first': 0, 'here': [], 'problem': None}, 'the first upload makes its app')
    b.check((send('0' * 64, 0, pieces[0]), send(ticket, 0, pieces[0], 'f' * 64), send(ticket, 0, pieces[0] + b'x'), send(ticket, 11, b'x')) == (403, 400, 400, 400), 'a wrong ticket, a damaged piece and a changed file are refused')
    b.check(send(ticket, 4, pieces[4]) == 200 and show(ticket)['here'] == [4], 'pieces come in any order')
    b.check(all(send(ticket, n, pieces[n]) == 200 for n in range(6)), 'the upload begins')
    b.wait(lambda: show(ticket)['first'] == 1, 'small files are saved as soon as they are here')
    b.kill_vault(), os.rename(b.srv + '/apps/' + archives, b.dir + '/away')
    r = subprocess.run(b.vault_command(), capture_output=True, text=True, timeout=20)
    b.check(r.returncode == 1 and 'is missing' in r.stderr, 'without its disk the vault does not start an upload again')
    os.rename(b.dir + '/away', b.srv + '/apps/' + archives), b.start_vault()
    b.check(show(ticket) == 403, 'after a restart the panel allows it again')
    ticket = allow()
    b.check(show(ticket)['here'] == [1, 2, 3, 4, 5] and b.owner('GET', archives + '/uploads')[0]['arrived'] == 6, 'and nothing is sent twice')
    b.check([send(ticket, n, pieces[n]) for n in (6, 7, 0)] == [200] * 3, 'a piece that is sent again after a lost answer does no harm')
    b.allow('m1', archives), b.run('init', 'archives'), os.makedirs(b.home + '/data'), write(b.home + '/data/x', 'x'), sh('chown', '-R', f'{USER}:{USER}', b.home)
    send(ticket, 8, pieces[8]), time.sleep(.3), b.kill_vault()
    b.start_vault()
    ticket = allow()
    b.wait(lambda: show(ticket)['first'] == 9, 'a vault that dies while it saves does it again')
    b.check(b.run('now', 'archives').returncode == 0 and len(b.owner('GET', archives)) == 1, 'a machine can use the app in between')
    b.check(all(send(ticket, n, pieces[n]) == 200 for n in (9, 10)), 'the last pieces arrive')
    b.wait(lambda: show(ticket) == {'backup': 2}, 'and the upload is a backup')
    b.check(send(ticket, 10, pieces[10]) in (404, None) and show(ticket) == {'backup': 2}, 'a piece that is sent again after that changes nothing')
    b.check(os.listdir(b.srv + '/archives') == [] and b.owner('GET', archives + '/uploads') == [], 'without anything left beside it')
    made = b.owner('GET', archives)[1]
    b.check((made['label'], made['machine'], made['warnings'], sorted(made['parts'])) == ('PS5', 'me.upload', False, ['files', 'files-2', 'files-3']), 'with its name')
    seen = lambda path: [(x['name'], x['size']) for x in b.owner('GET', archives + '/2/files?' + urllib.parse.urlencode({'path': path}))]
    b.wait(lambda: os.path.exists(b.dir + '/secrets/catalogue/' + archives) and b.owner('GET', archives + '/find?text=game.pkg'), 'its files can be found')
    b.check(seen('/') == [('photos', 0), ('game.pkg', 300 << 20)], 'the owner sees one folder')
    b.check(seen('/photos') == [('empty', 0), ('ăî 日.jpg', 5)], 'whose files were saved at different times')
    ticket = b.owner('POST', archives + '/2/ticket', {'format': 'tar', 'places': [{'path': '/photos'}, {'path': '/game.pkg'}]})['ticket']
    c = http.client.HTTPConnection('127.0.0.1', b.port, timeout=60)
    c.request('GET', f'/-/files/{ticket}/x')
    r = c.getresponse()
    b.check(r.status == 200, 'a download waits until old backups are deleted')
    archive = tarfile.open(fileobj=io.BytesIO(r.read()))
    game = archive.extractfile('game.pkg').read()
    b.check(sorted(archive.getnames()) == ['game.pkg', 'photos', 'photos/empty', 'photos/ăî 日.jpg'] and game == b''.join(pieces[1:]) and all(archive.getmember(path).mtime == time_ms / 1000 for path in paths), 'and downloads exactly what was uploaded')
    b.check('--unverified' in b.run('restore', 'archives', '2', '--target', b.home + '/back', code=1).err, 'no machine has signed it, and restore says so')
    b.run('restore', 'archives', '2', '--target', b.home + '/back', '--unverified')
    b.check(open(b.home + '/back/game.pkg', 'rb').read() == game and open(b.home + '/back/photos/ăî 日.jpg').read() == 'photo', 'with --unverified it does')
    b.check('limit' in b.owner('GET', archives + '/space')['notice']['text'], 'an upload can go over the limit of the app')
    gone = start(files)['id']
    send(allow(gone), 0, pieces[0]), b.owner('DELETE', f'{archives}/uploads/{gone}')
    b.check(os.listdir(b.srv + '/archives') == [] and len(b.owner('GET', archives)) == 2, 'an upload can be given up, and no upload was cleaned away')
    empty = start(files[2:], label='empty')['id']
    b.wait(lambda: show(allow(empty)) == {'backup': 3} if b.owner('GET', archives + '/uploads') else True, 'an upload without content is complete at once')
    b.owner('PUT', archives, {'retention': {'daily': 1, 'weekly': 0, 'monthly': 0}, 'limit_mb': None, 'at': []}), [b.run('now', 'archives') for _ in range(4)]
    trashed = lambda: [x['number'] for x in b.owner('GET', archives) if x['trashed']]
    b.wait(lambda: trashed() == [1, 4], 'retention is about the backups of machines, and not about uploads')
    five = [start(files[:1])['id'] for _ in range(5)]
    here = os.listdir(b.srv + '/archives')
    start(files, code=409), b.check(os.listdir(b.srv + '/archives') == here, 'an upload that is refused leaves nothing behind')
    [b.owner('DELETE', f'{archives}/uploads/{id}') for id in five]


def change_file(b, path, **values):
    """Changes a file of the vault while it is stopped."""
    b.stop_vault()
    content = json.load(open(path))
    content.update(values), write(path, json.dumps(content))
    b.start_vault()


def many_files(b):
    """One app with a large file and 150 small ones, and a backup of it."""
    data = b.home + '/data/'
    os.makedirs(data + 'many'), blob(data + 'big.bin', 40, 1)
    for n in range(150):
        write(f'{data}many/{n}', 'x' * n)
    b.setup(apps=(('m1', 'site'),)), b.run('now', 'site')
    return data


def damaged(b):
    """Data that the disk of the server loses, and a machine that suddenly has other files."""
    data, off, book = many_files(b), b.dir + '/off', b.srv + '/state/me.site.json'
    lost = lambda: json.load(open(book))['damage']
    state = lambda: b.owner('GET', 'overview')
    kinds = lambda: [x['kind'] for x in state()['apps'][0]['notices'] if x['kind'] in ('damaged', 'many-changes')]
    checked = lambda: json.load(open(book))['checked_ms']
    whole = lambda pack: os.path.exists(pack) and hashlib.sha256(open(pack, 'rb').read()).hexdigest() == os.path.basename(pack)

    files = lambda folder: glob.glob(f'{b.srv}/apps/me.site/{folder}')
    largest = lambda: max(files('data/*/*'), key=os.path.getsize)

    def change(file, length=None):
        """As a bad disk would."""
        os.chmod(file, 0o600)
        with open(file, 'r+b') as content:
            content.truncate(length) if length else (content.seek(100), content.write(b'damaged'))
    b.owner('PUT', 'offsite', {'repository': off}), b.wait(lambda: state()['offsite']['last_ms'], 'with an off-site copy')
    b.stop_vault(), os.rename(off, off + '-away')
    pack, listed = largest(), [json.loads(b.restic('cat', 'index', os.path.basename(x)).stdout) for x in files('index/*')]
    trees = [x['id'] for index in listed for x in index['packs'] if x['blobs'][0]['type'] == 'tree']
    broken = [pack, *files('data/*/' + trees[0]), files('index/*')[0], *files('snapshots/*'), *files('keys/*'), files('config')[0]]
    config, _ = open(broken[-1], 'rb').read(), [change(x) for x in broken]
    # The part of the check that has this file: restic counts by the first byte of its name.
    change_file(b, book, checks=int(os.path.basename(pack)[:2], 16) % 30, checked_ms=None)
    b.wait(lambda: kinds() == ['damaged'], 'the vault checks a part of the data every day, and tells the owner what is damaged')
    b.check(os.path.exists(pack) and checked() is None, 'while the other place does not answer, nothing is given up')
    b.stop_vault(), shutil.rmtree(os.path.dirname(pack))  # and then even its folder
    os.rename(off + '-away', off), b.start_vault(), b.wait(checked, 'later it answers')
    b.check(all(whole(x) for x in broken[:-1]) and open(broken[-1], 'rb').read() == config and kinds() == [] and b.restic('check', '--read-data', '--no-lock').returncode == 0, 'and everything comes back from there')
    b.stop_vault(), [os.remove(x) for x in files('keys/*')], change_file(b, book, checked_ms=None), b.wait(checked, 'when the key of the repository is gone')
    b.check(kinds() == [] and b.restic('check', '--no-lock').returncode == 0, 'it comes back too')
    b.owner('DELETE', 'offsite'), b.check(state()['offsite'] is None, 'the copy can be stopped')
    write(data + 'new.txt', 'new'), b.run('now', 'site')
    b.stop_vault(), change(largest(), length=1000), change_file(b, book, checked_ms=None)
    b.wait(checked, 'without a copy')
    b.check(kinds() == ['damaged'] and 'backup 1, 2 needs, for example for ' + data + 'big.bin' in state()['apps'][0]['notices'][0]['text'] and os.listdir(b.srv + '/damaged'), 'the owner hears which backups need a file that became too short, and it is taken out')
    known = lost()['files']
    b.owner('POST', 'me.site/accept'), b.check(kinds() == [], 'the owner can accept that')
    change_file(b, book, checked_ms=None), b.wait(checked, 'the next check')
    b.check(kinds() == [] and lost()['files'] == known, 'does not say it again')
    b.stop_vault(), change(largest()), change_file(b, book, checks=int(os.path.basename(largest())[:2], 16) % 30, checked_ms=None), b.wait(checked, 'when more is lost')
    b.check(kinds() == ['damaged'] and len(lost()['files']) > len(known), 'the owner hears about it, although they accepted what was lost before')
    # Restic says once that it had to send a file again, and counts it as an error.
    b.run('now', 'site', code=3), b.run('now', 'site'), change_file(b, book, checked_ms=None), b.wait(checked, 'the next backup')
    b.check(kinds() == [] and b.restic('check', '--read-data', '--no-lock').returncode == 0, 'sends again what was lost')

    b.stop_vault(), [os.remove(x) for x in files('index/*')], change_file(b, book, checked_ms=None), b.wait(checked, 'when an index is gone')
    b.check(kinds() == [] and b.restic('check', '--no-lock').returncode == 0, 'restic makes it again, and nothing is lost')

    trashed = lambda: [x['number'] for x in b.owner('GET', 'me.site') if x['trashed']]
    for n in range(100):
        os.remove(f'{data}many/{n}')
    b.run('now', 'site'), b.wait(lambda: kinds() == ['many-changes'], 'when most files are gone, the owner hears about it')
    before = trashed()
    b.owner('PUT', 'me.site', {'retention': {'daily': 1, 'weekly': 0, 'monthly': 0}, 'limit_mb': None, 'at': []}), b.run('now', 'site'), time.sleep(1)
    b.check(trashed() == before, 'and nothing is deleted')
    b.owner('POST', 'me.site/accept'), b.wait(lambda: kinds() == [] and len(trashed()) > len(before), 'until the owner accepts it')


def offsite(b):
    """A second copy somewhere else, and a new server after the old one is lost."""
    data, off = many_files(b), b.dir + '/off'
    for bad in ('off', 'sftp:-oProxyCommand=x:/y', 'sftp://x@-oProxyCommand=x/y', 'sftp:x/y@-oProxyCommand=x:/z', b.srv + '/off', 'rest:http://x', 's3:'):
        b.check('use s3:, b2:' in b.owner('PUT', 'offsite', {'repository': bad}, code=502), f'{bad} is refused before restic sees it')
    b.owner('PUT', 'offsite', {'repository': off, 'environment': {'LD_PRELOAD': 'x'}}, code=502), b.owner('GET', 'offsite/kit', code=404)
    write(b.dir + '/secrets/passwords/offsite.json', 'old')
    old_key = b.owner('GET', 'offsite/key')['key']
    b.check(old_key.startswith('ssh-ed25519 ') and b.owner('GET', 'offsite/key')['key'] == old_key, 'there is one key for an SFTP server')
    b.owner('PUT', 'offsite', {'repository': off})
    state = lambda: b.owner('GET', 'overview')
    done = lambda: state()['offsite']['last_ms'] is not None
    b.wait(done, 'everything is copied to the other place')
    kit = b.owner('GET', 'offsite/kit')

    env = {'RESTIC_PASSWORD': kit['password'], 'PATH': '/usr/bin:/bin', 'HOME': b.dir}

    def copy(*args, **options):
        return subprocess.run([b.bin + '/restic', '-r', off, '--no-cache', *args], env=env, capture_output=True, text=True, check=True, **options).stdout
    copies = lambda tag: len(json.loads(copy('snapshots', '--json', '--no-lock', '--tag', tag)))
    b.check(kit['repository'] == off and copies('me.site') == copies('server') == 1 and 'password' not in str(state()['offsite']), 'and can be opened with the recovery password')
    secrets = copy('ls', 'latest', '--tag', 'server')
    b.check('/server.key' in secrets and '/passwords/me.site' in secrets and 'catalogue' not in secrets, 'the keys of the server are in it')
    b.check(re.findall('/.*offsite.*', secrets) == ['/passwords/offsite.json'], 'and what belongs to the copy itself is not')
    write(data + 'new.txt', 'new'), b.run('now', 'site'), b.wait(lambda: copies('me.site') == 2, 'a new backup is copied at once')

    # The copies of an app that is gone stay for 30 days, and the newest one of all others stays for good.
    b.owner('DELETE', 'offsite'), b.owner('GET', 'offsite/kit', code=404), b.check(state()['offsite'] is None, 'the copy can be stopped')
    b.owner('PUT', 'offsite', {'repository': off})
    for tag, time_ in (('me.gone', '2020-01-01 00:00:00'), ('me.site', '2020-01-01 00:00:00')):
        copy('backup', '--host', 'respaldo', '--tag', tag, '--time', time_, b.home + '/m1/config.toml')
    b.wait(done, 'the other place can be used again'), change_file(b, b.dir + '/secrets/offsite.json', last_ms=0)
    day = lambda **values: change_file(b, b.dir + '/secrets/offsite.json', last_ms=0, **values)
    b.wait(lambda: state()['offsite']['last_ms'] > 0, 'once a day old copies go')
    b.check(copies('me.gone') == 0 and copies('me.site') >= 3 and '2020-' not in copy('snapshots', '--json', '--no-lock'), 'and only those')


    cut = subprocess.Popen([b.bin + '/restic', '-r', off, '--no-cache', 'check', '--read-data', '--limit-download', '50'], env=env, stdout=subprocess.DEVNULL)
    b.wait(lambda: any(len(x) == 64 for x in os.listdir(off + '/locks')), 'a check of the copy is cut short, and leaves its lock')
    cut.kill(), cut.wait(), os.remove(max(glob.glob(off + '/data/*/*'), key=os.path.getsize))
    root = json.loads(copy('snapshots', '--json', '--no-lock', '--tag', 'me.site'))[-1]['tree']
    packs = [x for name in os.listdir(off + '/index') for x in json.loads(copy('cat', 'index', name, '--no-lock'))['packs']]
    folders = next(glob.glob(off + '/data/*/' + x['id'])[0] for x in packs if root in [blob['id'] for blob in x['blobs']])
    os.chmod(folders, 0o600)
    with open(folders, 'r+b') as content:
        content.write(b'damaged' * 20)
    write(data + 'new.txt', 'newer'), b.run('now', 'site')
    b.wait(lambda: 'here or in the copy' in (state()['offsite']['problem'] or ''), 'when the copy has lost something, a new one can fail')
    day(), b.wait(lambda: 'the copy is damaged' in (state()['offsite']['problem'] or ''), 'once a day the owner hears why')
    day(), b.wait(lambda: state()['offsite']['last_ms'] > 0 and state()['offsite']['problem'] is None, 'and it is sent again')

    b.owner('PUT', 'me.site', {'retention': None, 'limit_mb': 5000, 'at': ['04:00']})
    snapshots = lambda: set(os.listdir(b.srv + '/apps/me.site/snapshots'))
    confirmed = snapshots()
    b.restic('backup', '--quiet', b.home + '/m1/config.toml')
    unconfirmed = snapshots() - confirmed
    os.remove(max(glob.glob(b.srv + '/apps/me.site/data/*/*'), key=os.path.getsize)), b.run('now', 'site')
    before = b.owner('GET', 'me.site')
    newest = lambda: json.loads(copy('dump', 'latest', '--tag', 'me.site', '/offsite/me.site.json'))['backups'][-1]['number']
    b.wait(lambda: newest() == before[-1]['number'], 'the last backup is copied, without a file that the disk has just lost')
    os.rename(off, off + '-away'), b.run('now', 'site'), b.wait(lambda: state()['offsite']['problem'], 'the one after it is not')
    b.stop_vault(), os.rename(off + '-away', off)
    [copy('backup', '--host', 'respaldo', '--tag', tag, '--time', '2100-01-01 00:00:00', b.home + '/m1/config.toml') for tag in ('me.site', 'server')]
    kept = json.load(open(b.dir + '/secrets/offsite.json'))
    shutil.copytree(off, off + '-less'), os.remove(max(glob.glob(off + '-less/data/*/*'), key=os.path.getsize))
    os.rename(b.dir + '/secrets', b.dir + '/lost-secrets'), os.rename(b.srv, b.dir + '/lost'), os.makedirs(b.srv)
    os.mkdir(b.dir + '/secrets', 0o700), sh('ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-f', b.dir + '/new.key'), shutil.copy(b.dir + '/new.key', b.dir + '/secrets/offsite.key')
    command, password = [*b.vault_command(), '--recover', off], lambda text: {'RESPALDO_RECOVERY_PASSWORD': text}
    recover = lambda text: subprocess.run(command, env=password(text), capture_output=True, text=True)
    r = recover('wrong')
    b.check(r.returncode == 1 and 'password' in r.stderr and not os.path.exists(b.dir + '/secrets/vault.json'), 'a wrong recovery password opens nothing')
    cut = subprocess.Popen(command, env=password(kit['password']), stderr=subprocess.DEVNULL)
    b.wait(lambda: os.path.exists(b.srv + '/apps/me.site'), 'a recovery is cut short'), cut.kill(), cut.wait(), b.wait_unlocked()
    half = subprocess.run(b.vault_command(), capture_output=True, text=True)
    b.check(half.returncode == 1 and 'Start it again with --recover' in half.stderr, 'the server does not start with half of the backups')
    r = recover(kit['password'])
    b.check(r.returncode == 0 and 'Everything is back' in r.stdout, 'a new server gets everything back' + r.stderr)
    b.check(len(unconfirmed) == 1 and not unconfirmed & snapshots(), 'without what belongs to no backup')
    b.check(open(b.dir + '/secrets/offsite.key').read() == open(b.dir + '/new.key').read() and not os.path.exists(b.dir + '/secrets/offsite.key.pub'), 'and keeps its own key for the other place')
    b.check(recover(kit['password']).returncode == 1, 'and never on top of another one')
    less = [b.bin + '/respaldo-vault', '--data', b.dir + '/less', '--config', b.dir + '/less-secrets/vault.json', '--restic', b.bin + '/restic', '--accept-terms', '--recover', off + '-less']
    r = subprocess.run(less, env=password(kit['password']), capture_output=True, text=True)
    b.check(r.returncode == 0 and 'Everything' not in r.stdout and 'not everything in it' in r.stdout and 'damaged data' in r.stderr and 'in use' not in r.stderr, 'when the copy has lost something, everything else comes back, and it says so ' + r.stdout + r.stderr)
    b.check(all(hashlib.sha256(open(x, 'rb').read()).hexdigest() == os.path.basename(x) for x in glob.glob(b.dir + '/less/apps/me.site/data/*/*')), 'no file with holes is left')
    b.start_vault()
    after = b.owner('GET', 'me.site')
    b.check([(x['number'], x['parts']) for x in after] == [(x['number'], x['parts']) for x in before] and state()['apps'][0]['backups']['choice']['at'] == ['04:00'], 'with all backups that were copied, and the settings')
    b.run('restore', 'site', '--target', b.home + '/back')
    b.check(open(b.home + '/back' + data + 'big.bin', 'rb').read() == open(data + 'big.bin', 'rb').read(), 'the machine trusts it, and its signed backups can be restored')
    b.check(json.loads(b.run('now', 'site', '--json').out)['backup'] > 1000 and [x for x in state()['apps'][0]['notices'] if x['kind'] != 'disk-low'] == [], 'and goes on with new backups')
    b.wait(done, 'which are copied too'), b.check(json.load(open(b.dir + '/secrets/offsite.json'))['password'] == kept['password'], 'with the same recovery password')


def leave_lock(b):
    """What a cleaning leaves behind when it is cut short."""
    env = {'RESTIC_PASSWORD_FILE': b.dir + '/secrets/passwords/me.site', 'PATH': '/usr/bin:/bin', 'HOME': b.dir}
    p = subprocess.Popen([b.bin + '/restic', '-r', b.srv + '/apps/me.site', '--no-cache', 'prune'], env=env, stdout=subprocess.DEVNULL)
    while not os.listdir(b.srv + '/apps/me.site/locks'):
        time.sleep(.001)
    p.kill(), p.wait()


def rules(b):
    """Two backups at once, unreadable files, and a server that disappears."""
    fresh = b.spawn([b.bin + '/respaldo', '--config', b.home + '/new/config.toml', 'link', 'http://127.0.0.1:1'], stdin=subprocess.DEVNULL, stderr=subprocess.PIPE)
    b.check('respaldo terms --accept' in fresh.communicate()[1] and fresh.returncode == 1, 'the agent does nothing until the terms are accepted')
    server = subprocess.run([b.bin + '/respaldo-vault', '--data', b.dir + '/x', '--config', '/dev/null'], capture_output=True, text=True)
    b.check('--accept-terms' in server.stderr and server.returncode == 1 and not os.path.exists(b.dir + '/x'), 'the vault does not start until the terms are accepted')
    [blob(f'{b.home}/data/{i}.bin', 60, i) for i in range(5)]
    b.setup(apps=(('m1', 'site'), ('m2', 'site')), init=False)
    b.check(b.ask('POST', '/me.site/') == 200, 'a machine adds an app'), b.allow('m2')
    b.check(b.ask('POST', '/me.site/', machine='m2') == 409, 'while one machine creates an app, another one cannot')
    b.ask('POST', f"/me.site/keys/{hashlib.sha256(b'key').hexdigest()}", b'key')  # and then it was interrupted
    both = [b.agent('init', 'site', machine=m, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) for m in ('m1', 'm2')]
    b.check([p.wait() for p in both] == [0, 1], 'of two machines that create it at once, one succeeds')
    b.run('init', 'site'), b.run('init', 'site', machine='m2')
    b.check(len(os.listdir(b.srv + '/apps/me.site/keys')) == 1 and b.restic('cat', 'config').returncode == 0, 'the app can be opened')
    second = subprocess.run(b.vault_command(), capture_output=True, text=True, timeout=10)
    b.check(second.returncode == 1 and 'already uses' in second.stderr, 'a second vault on the same folder does not start')
    p = b.agent('now', 'site', stderr=subprocess.DEVNULL)
    b.wait_stored(50 * MB, p)
    p.send_signal(signal.SIGSTOP)  # so that it cannot end during the next checks
    b.check('already running' in b.run('now', 'site', code=1).err, 'a second backup on the same machine is refused')
    b.check('another machine' in b.run('now', 'site', code=1, machine='m2').err, 'a second machine has to wait')
    b.kill_vault(), b.start_vault()
    b.check('another machine' in b.run('now', 'site', code=1, machine='m2').err, 'also after the vault restarts')
    p.send_signal(signal.SIGCONT)
    b.check(p.wait() == 0, 'the first one is not disturbed')
    b.run('now', 'site', machine='m2')
    b.check(len(b.backups()) == 2, 'afterwards the second machine can go')
    leave_lock(b), b.run('now', 'site')
    b.check(True, 'a lock that a cleaning has left behind stops nobody')
    write(b.home + '/data/secret', 'x'), os.chmod(b.home + '/data/secret', 0)
    r = b.run('now', 'site', '--json', code=3)
    b.check(json.loads(r.out)['warnings'], 'an unreadable file gives a warning and exit code 3, and the rest is saved')
    b.kill_vault()
    p = b.agent('now', 'site', stderr=subprocess.PIPE)
    time.sleep(2), b.start_vault()
    b.check(p.wait() == 3, 'a backup waits for a server that is restarting')
    blob(b.home + '/data/more.bin', 200, 9)
    p, start = b.agent('now', 'site', stderr=subprocess.PIPE), b.stored()
    b.wait_stored(start + 30 * MB, p)
    b.kill_vault(), write(b.srv + '/state/me.site.run', '{"machine": "me.m2", "before": []}'), b.start_vault()
    b.check(p.wait(60) == 1 and 'another machine' in p.stderr.read(), 'a machine that was silent for too long and lost its turn stops at once, and says why')
    b.run('now', 'site', machine='m2', code=3)


SCENARIOS = {f.__name__.replace('_', '-'): f for f in (attack, killed, stopped, server_dies, confirmed, signed, linking, panel, copied_key, retention, space, databases, schedule, full_disk, full_server, slow_connection, restore, rules, files, uploads, damaged, offsite)}


def main():
    names = sys.argv[1:] or list(SCENARIOS)
    if len(names) > 1:  # each in its own process, all at once
        jobs = [subprocess.Popen([sys.executable, __file__, n]) for n in names]
        sys.exit(any([j.wait() for j in jobs]))
    name = names[0]
    b = Bench(name, 9100 + list(SCENARIOS).index(name))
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
