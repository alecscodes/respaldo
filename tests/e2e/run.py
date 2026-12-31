#!/usr/bin/env python3
"""End-to-end scenarios on the real programs. Linux only, run as root: sudo tests/e2e/run.py [scenario...]

Root is only needed to prepare the test: a small disk, a memory limit and a separate user. Respaldo
itself always runs as that user. Every scenario ends with an official `restic check --read-data`.
"""
import fcntl, glob, hashlib, http.client, json, os, random, re, shutil, signal, socket, sqlite3, stat, subprocess, sys, tempfile, threading, time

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
        os.makedirs(self.home), os.makedirs(self.srv)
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
        machines, names = {}, {app for _, app in apps}
        for machine in dict(apps):
            folder = f'{self.home}/{machine}'
            os.makedirs(folder), os.chmod(folder, 0o700)
            mine = [app for m, app in apps if m == machine]
            with open(folder + '/config.toml', 'w') as f:
                f.write(f'server = "http://127.0.0.1:{self.address}"\nmachine = "{machine}"\nstate_dir = "state"\n')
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
            json.dump({'machines': machines, 'apps': {a: {'password_file': self.dir + '/password'} for a in names}, 'reserve_mb': 0, **options}, f)
        self.start_vault()
        if init:
            self.run('init', 'site')

    def ask(self, method, path, body=b'', machine='m1', key=None, at=None, nonce=None, sign=True, sent=None, signed_path=None, answer=True):
        """One request as a machine would sign it, or not quite."""
        from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey as Key
        key = key or Key.from_private_bytes(bytes.fromhex(open(f'{self.home}/{machine}/machine.key').read()))
        at, nonce, digest = str(at or int(time.time() * 1000)), nonce or os.urandom(16).hex(), hashlib.sha256(body).hexdigest()
        message = b'respaldo-req-v1'
        for part in (method, signed_path or path, machine, at, nonce, digest):
            message += len(part.encode()).to_bytes(4, 'big') + part.encode()
        headers = {'machine': machine, 'time': at, 'nonce': nonce, 'body': digest, 'signature': key.sign(message).hex()} if sign else {}
        c = http.client.HTTPConnection('127.0.0.1', self.port, timeout=10)
        c.putrequest(method, path, skip_accept_encoding=True)
        sent = body if sent is None else sent
        for k, v in headers.items():
            c.putheader('x-respaldo-' + k, v)
        c.putheader('content-length', str(len(sent)))
        c.endheaders(sent)
        return c.getresponse().status if answer else c.close()

    # Vault

    def vault_command(self):
        return [self.bin + '/respaldo-vault', '--data', self.srv, '--config', self.dir + '/vault.json', '--listen', f'127.0.0.1:{self.port}', '--restic', self.bin + '/restic', '--accept-terms']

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

    def admin(self, action, code=200):
        """What only the owner of the server may do."""
        r = sh('curl', '-s', '-o', '/dev/null', '-w', '%{http_code}', '-X', 'POST', '--unix-socket', self.srv + '/admin/socket', 'http://vault/' + action)
        self.check(int(r) == code, f'the owner asks {action}: {code}')

    def wait(self, done, what):
        limit = time.time() + 60  # the vault deletes nothing in its first 20 seconds
        while not done() and time.time() < limit:
            time.sleep(.1)
        self.check(done(), what)

    def restic(self, *args):
        env = {'RESTIC_PASSWORD': 'test', 'PATH': '/usr/bin:/bin', 'HOME': self.dir}
        return subprocess.run([self.bin + '/restic', '-r', self.srv + '/apps/site', '--no-cache', *args], env=env, capture_output=True, text=True)

    def verify(self):
        self.kill_vault()
        with open(self.srv + '/lock') as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)  # a restic that the vault started may still be deleting
        r = self.restic('check', '--read-data')
        self.check(r.returncode == 0, 'official restic check --read-data' + ('' if r.returncode == 0 else '\n' + (r.stdout + r.stderr)[-900:]))

    def stored(self):
        return sum(e.stat().st_size for d in os.scandir(self.srv + '/apps/site/data') for e in os.scandir(d.path))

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
    """A connection between the machines and the vault that is slow, or loses requests or answers."""

    def __init__(self, bench, rate=None):
        self.port, self.rate, self.block, self.lose, self.lost = bench.port, rate, None, None, threading.Event()
        self.sent = 0  # bytes on the way to the vault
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
                target.sendall(data)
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
    files = lambda: {path: entry for path, entry in manifest(b.srv + '/apps/site').items() if entry[-1]}
    before, ask = files(), b.ask

    new = b'new data'
    name = hashlib.sha256(new).hexdigest()
    snapshot = os.listdir(b.srv + '/apps/site/snapshots')[0]
    pack = next(f for _, _, files in os.walk(b.srv + '/apps/site/data') for f in files)
    now = int(time.time() * 1000)
    clean = hashlib.sha256(b'clean').hexdigest()
    b.check(ask('POST', f'/site/data/{name}', new) == 409, 'data without an open backup: refused')
    b.check(ask('POST', f'/site/locks/{name}', new) == 409, 'a lock without an open backup: refused')
    b.check(ask('POST', '/site/run/begin', BEGIN) == 200, 'a backup can begin')
    b.check(ask('POST', '/site/run/begin', BEGIN, at=now) == 425, 'an earlier request to begin arrives late: refused')
    finish = lambda number=2, **parts: json.dumps({'number': number, 'parts': parts, 'label': None, 'warnings': False}).encode()
    arrived = hashlib.sha256(b'snapshot').hexdigest()
    ask('POST', f'/site/snapshots/{arrived}', b'snapshot')
    for want, what, got in [
        (200, 'a correct request is accepted', ask('POST', f'/site/data/{name}', new)),
        (403, 'not signed', ask('GET', '/site/config', sign=False)),
        (403, 'signed with another key', ask('POST', f'/site/data/{name}', new, key=Key.generate())),
        (403, 'unknown machine', ask('GET', '/site/config', machine='mx', key=Key.generate())),
        (403, 'machine 2 reads the app of machine 1', ask('GET', '/site/config', machine='m2')),
        (403, 'machine 2 writes to the app of machine 1', ask('POST', f'/site/data/{name}', new, machine='m2')),
        (403, 'machine 2 begins a backup of machine 1', ask('POST', '/site/run/begin', BEGIN, machine='m2')),
        (403, 'signature taken from another address', ask('GET', '/site/config', signed_path='/site/keys/')),
        (403, 'request from 10 minutes ago', ask('GET', '/site/config', at=now - 600_000)),
        (403, 'request from the future', ask('GET', '/site/config', at=now + 600_000)),
        (403, 'delete a backup', ask('DELETE', f'/site/snapshots/{snapshot}')),
        (403, 'delete data', ask('DELETE', f'/site/data/{pack}')),
        (403, 'delete the config', ask('DELETE', '/site/config')),
        (403, 'replace the config', ask('POST', '/site/config', b'other')),
        (403, 'add a key', ask('POST', f'/site/keys/{name}', new)),
        (403, 'pass off an old backup as this one', ask('POST', '/site/run/finish', finish(files=snapshot))),
        (404, 'claim a backup that is not there', ask('POST', '/site/run/finish', finish(files='a' * 64))),
        (404, 'claim a backup of which only one part is there', ask('POST', '/site/run/finish', finish(database='a' * 64, files=arrived))),
        (403, 'claim another number', ask('POST', '/site/run/finish', finish(1, files=arrived))),
        (400, 'a backup without parts', ask('POST', '/site/run/finish', finish())),
        (400, 'a label that changes the terminal', ask('POST', '/site/run/finish', finish(files=arrived).replace(b'null', b'"\\u001b[2J"'))),
        (403, 'machine 2 lists the backups of machine 1', ask('GET', '/site/backups', machine='m2')),
        (400, 'content changed on the way', ask('POST', f'/site/data/{clean}', b'clean', sent=b'virus')),
        (400, 'a name that is not the hash', ask('POST', f"/site/data/{'a' * 64}", b'x')),
        (400, 'a path with ..', ask('GET', '/site/data/../../vault.json')),
        (400, 'an encoded path', ask('GET', '/site/snapshots/%2e%2e%2fconfig')),
        (400, 'an app name with ..', ask('GET', '/../config')),
        (403, 'a one-time number that is too long', ask('GET', '/site/config', nonce='a' * 5000)),
    ]:
        b.check(got == want, f'{what}: {got}')
    for i in range(20):
        piece = os.urandom(4 * MB)
        ask('POST', f'/site/data/{hashlib.sha256(piece).hexdigest()}', piece, answer=False)
    limit, uploads = time.time() + 10, lambda: os.listdir(b.srv + '/uploads')
    while uploads() and time.time() < limit:
        time.sleep(.1)
    b.check(uploads() == [], 'machines that hang up during an upload leave no temporary files')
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
    os.remove(f'{b.srv}/apps/site/snapshots/{arrived}')
    for path in files().keys() - before.keys():  # the uploads that arrived before the machine hung up
        os.remove(f'{b.srv}/apps/site/{path}') if path.startswith('data/') else None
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
        b.check(os.listdir(b.srv + '/apps/site/locks') == [], f'{what}: leaves no lock')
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
    b.kill_vault(), write(b.srv + '/state/site.run', '{"machine": "m1", "before": []}')
    restic = b.bin + '/restic'
    os.rename(restic, restic + '.real'), write(b.dir + '/slow', '')
    write(restic, f'#!/bin/sh\n[ -e {b.dir}/slow ] && sleep 3\nexec {restic}.real "$@"\n'), os.chmod(restic, 0o755)
    b.start_vault()
    b.check(b.ask('POST', '/site/run/begin', BEGIN) == 202, 'after a backup that was cut short the vault cleans up')
    time.sleep(.5), b.kill_vault()
    second = subprocess.run(b.vault_command(), capture_output=True, text=True, timeout=10)
    b.check(second.returncode == 1 and 'already uses' in second.stderr, 'a new vault waits until the restic of the dead one has ended')
    b.start_vault()
    b.check(b.ask('POST', '/site/run/begin', BEGIN) == 202, 'and cleans up again, because the first time did not finish')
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
    b.kill_vault(), write(b.srv + '/state/site.run', '{"machine": "m1", "before": []}'), b.start_vault()
    book = json.load(open(b.srv + '/state/site.json'))
    b.check(b.ask('POST', '/site/run/finish', book['backups'][0]['proof']['body'].encode()) == 200, 'the machine asks again')
    b.check(not os.path.exists(b.srv + '/state/site.run') and len(b.backups()) == 1, 'and the run is closed')
    b.run('now', 'site')
    b.check([x['backup'] for x in b.backups()] == [1, 2], 'the next one gets the next number')
    b.kill_vault()
    good = open(b.srv + '/state/site.json').read()
    for what, content in (('damaged', good[:-20]), ('from another version', good.replace('"version":1', '"version":2'))):
        write(b.srv + '/state/site.json', content)
        r = subprocess.run(b.vault_command(), capture_output=True, text=True, timeout=10)
        b.check(r.returncode == 1 and 'state/site.json' in r.stderr, f'with a registry that is {what} the vault does not start, and names the file')
    write(b.srv + '/state/site.json', good)
    for what, path in (('registry', '/state/site.json'), ('folder with the backups', '/apps/site')):
        os.rename(b.srv + path, b.dir + '/gone')
        r = subprocess.run(b.vault_command(), capture_output=True, text=True, timeout=10)
        b.check(r.returncode == 1 and path in r.stderr, f'without the {what} of an app the vault does not start, and does not begin a new one')
        os.rename(b.dir + '/gone', b.srv + path)
    b.start_vault()
    b.kill_vault(), os.rename(b.srv, b.dir + '/gone'), os.makedirs(b.srv), b.start_vault()
    b.check('not set up' in b.run('list', 'site', code=1).err, 'when the disk of the server is not mounted, nobody hears that there are no backups')
    os.rename(b.srv, b.dir + '/empty'), os.rename(b.dir + '/gone', b.srv)
    try:
        b.ask('GET', '/site/backups')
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
    config, machines = b.home + '/m2/config.toml', json.load(open(b.dir + '/vault.json'))['machines']
    b.check('[trust]' in b.run('restore', 'site', *target, code=1, machine='m2').err, 'another machine needs the public key of the first one')
    b.check([x['verified'] for x in b.backups()] == [True, True], 'the machine recognizes its own backups')
    text = open(config).read()
    write(config, text + f'\n[trust]\nm1 = ["{machines["m2"]["public"]}"]\n')
    b.check('signature' in b.run('restore', 'site', *target, code=1, machine='m2').err, 'with the wrong key it refuses')
    write(config, text + f'\n[trust]\nm1 = ["{machines["m2"]["public"]}", "{machines["m1"]["public"]}"]\n')
    b.run('restore', 'site', *target, machine='m2')
    b.check(back() == 'second', 'with the right key it restores'), shutil.rmtree(b.home + '/back')

    book = json.load(open(b.srv + '/state/site.json'))
    first, second = book['backups']
    other = {**second, 'proof': {**second['proof'], 'body': first['proof']['body']}}
    for what, latest in (('with other content', other), ('that is an old one with a new date', {**second, 'proof': first['proof'], 'time_ms': second['time_ms'] + 86_400_000}), ('that is an old one with a new number', {**first, 'number': 2})):
        b.kill_vault(), write(b.srv + '/state/site.json', json.dumps({**book, 'backups': [first, latest]})), b.start_vault()
        r = b.run('restore', 'site', *target, code=1)
        b.check(re.search('signature|damaged', r.err) and not os.path.exists(b.home + '/back'), f'a backup {what} is refused, and nothing is written')
        b.check(b.run('list', 'site', code=None).returncode == 1 or [x['verified'] for x in b.backups()] == [True, False], 'the list says so too')
    b.kill_vault(), write(b.srv + '/state/site.json', json.dumps(book)), b.start_vault()
    write(config, text)
    b.run('restore', 'site', *target, '--unverified', machine='m2')
    b.check(back() == 'second', 'with --unverified the owner can still get the data'), shutil.rmtree(b.home + '/back')
    one, two = (json.loads(x['proof']['body'])['parts']['files'] for x in (first, second))
    snapshots = b.srv + '/apps/site/snapshots/'
    os.rename(snapshots + two, b.dir + '/two'), shutil.copy(snapshots + one, snapshots + two)
    shutil.rmtree(b.home + '/m1/state/cache')
    b.run('restore', 'site', *target, code=1)
    b.check(not os.path.exists(f'{b.home}/back{b.home}/data/f.txt'), 'a snapshot whose content was replaced is refused')
    os.rename(b.dir + '/two', snapshots + two)


def retention(b):
    """Old backups go to the trash and then away, but never one with Keep or one of the last 3 good ones."""
    week, state, big = 7 * 24 * 3600 * 1000, b.srv + '/state/site.json', b.home + '/data/big.bin'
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
    b.check(b.ask('POST', '/site/backups/1/unkeep') == 400 and b.ask('POST', '/site/backups/4/trash') == 400, 'a machine cannot remove Keep or use the trash')
    b.check(b.ask('POST', '/site/backups/4/keep', machine='m2') == 403, 'a machine cannot touch the backups of another app')
    b.check(stat.S_IMODE(os.stat(b.srv + '/admin').st_mode) == 0o700, 'only the owner of the server can reach the admin socket')
    b.admin('site/1/trash', 409), b.admin('site/9/keep', 404), b.admin('other/1/keep', 404), b.admin('site/3/untrash', 200), b.admin('site/5/trash', 200)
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
{restic}.real "$@"; code=$?
for step in forget prune; do
    case " $* " in *" $step "*) [ -e {hold}$step ] && mv {hold}$step {hold}$step.reached && sleep 1;; esac
done
exit $code
"""), os.chmod(restic, 0o755), write(hold + 'forget', ''), write(hold + 'prune', '')
    b.start_vault(), change_state(age)
    write(b.srv + '/state/site.run', '{"machine": "m1", "before": []}')  # of a machine that has been silent for days
    for step in ('forget', 'prune'):
        b.wait(lambda: os.path.exists(f'{hold}{step}.reached'), f'after 7 days the trash is emptied, and the server stops just after `{step}`')
        b.kill_vault()
        b.check([x['number'] for x in json.load(open(state))['backups'] if x['trashed']] == [5], 'the list does not offer what may be gone')
        b.start_vault()
    b.wait(lambda: json.load(open(state))['loose'] == {}, 'then it starts again and finishes')
    b.check(not os.path.exists(b.srv + '/state/site.run'), 'a machine whose data may be gone cannot finish its backup any more')
    b.check(sorted(status()) == [1, 3, 4, 5, 6, 8], 'and nothing is deleted an hour too early')
    b.check(len(b.restic_snapshots()) == 6 and b.stored() < before - 9 * MB, f'the space is free: {before // MB} MB before, {b.stored() // MB} MB now')
    for n in (1, 4, 8):
        b.run('restore', 'site', str(n), '--target', f'{b.home}/back{n}')
    b.check(os.path.getsize(b.home + '/back4' + big) == 10 * MB, 'the others can still be restored')


def space(b):
    """A limit for the backups, and a disk that fills up."""
    b.small_disk(b.srv, 600)
    big, state = b.home + '/data/big.bin', b.srv + '/state/site.json'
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
    report = json.loads(sh('curl', '-s', '--unix-socket', b.srv + '/admin/socket', 'http://vault/site/space'))
    frees = {x['backup']: x['frees'] // MB for x in report['backups']}
    b.check(frees == {4: 20, 5: 60, 6: 60} and report['backups'][-1]['backup'] == 4 and report['space']['used'] > 140 * MB, f'the server says what each backup frees, the most first: {frees} MB')

    cleaned = log().count('choose what to delete')
    b.admin('site/5/delete', 409), b.admin('site/5/trash')
    b.wait(lambda: log().count('choose what to delete') > cleaned, 'the server cleans up')
    b.check(held() == [4, 5, 6] and b.stored() > 140 * MB, 'what the owner puts in the trash stays there, even when there is no space')
    b.admin('site/5/delete'), b.admin('site/6/trash'), b.admin('site/6/delete')
    b.wait(lambda: held() == [4] and b.stored() < 21 * MB, 'until the owner deletes it')
    b.wait(lambda: 'there is enough space again' in log(), 'and then the server says that all is well')

    blob(big, 200, 8)
    p = b.agent('now', 'site')
    b.wait_stored(90 * MB, p), p.kill(), p.wait()
    for kind in ('index', 'snapshots', 'data'):
        junk = ('junk for ' + kind).encode()
        b.check(b.ask('POST', f'/site/{kind}/{hashlib.sha256(junk).hexdigest()}', junk) == 200, f'a machine leaves junk in {kind}')
    b.kill_vault()
    b.check(b.stored() > 80 * MB and len(os.listdir(b.srv + '/apps/site/snapshots')) == 2, 'its backup is cut short, and what it sent is over the limit')
    os.remove(b.srv + '/state/site.run'), b.start_vault()  # as if the machine was silent for 15 minutes
    b.wait(lambda: b.stored() < 21 * MB, 'the vault deletes what belongs to no backup, also when restic stumbles over the junk')
    b.run('restore', 'site', '4', '--target', b.home + '/back')
    b.check(os.path.getsize(b.home + '/back' + big) == 20 * MB, 'and the good backup is whole')

    leave_free(b.srv, 140), blob(big, 100, 7)
    r = b.run('now', 'site', code=1)
    b.check('takes no new backups' in r.err and shutil.disk_usage(b.srv).free > 80 * MB, 'a backup stops before it uses the space that the server needs for itself')
    os.remove(b.srv + '/filler'), leave_free(b.srv, 90)
    b.check('takes no new backups' in b.run('now', 'site', code=1).err and b.ask('POST', '/site/run/begin', BEGIN) == 507, 'the next one is refused at the beginning')
    b.check(b.ask('POST', '/site/index/' + hashlib.sha256(b'x').hexdigest(), b'x') == 507, 'nothing else can fill the space that the server needs')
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
    text = open(b.home + '/m1/config.toml').read()
    write(b.home + '/m1/config.toml', re.sub('127.0.0.1:[0-9]+', f'127.0.0.1:{b.address}', text))
    proxy.lose = b'/run/finish'
    p = b.agent('now', 'site', stderr=subprocess.PIPE)
    b.check(proxy.lost.wait(30), 'the answer is lost')
    p.kill(), p.wait()
    proxy.lose = None
    b.check(alarm() == '' and len(b.backups()) == 4, 'a lost answer is not an alarm')
    sh('cp', '-a', b.home + '/m1', b.home + '/thief')
    os.remove(b.home + '/thief/state/site.last')
    b.check('key of m1 (backup 4)' in alarm('thief'), 'a copy that does not know the last backup gives an alarm at once')
    b.admin('site/trust/m1')
    b.check('key of m1 (backup 5)' in alarm(), 'and so does the machine itself, after a backup that it did not make')
    b.kill_vault(), b.start_vault()
    b.check('key of m1' in alarm() and len(b.backups()) == 7, 'the alarm stays, also after a restart, and the backups go on')
    b.check('someone else may have the key of m1' in open(b.dir + '/vault.log').read(), 'the owner of the server is told')
    b.admin('site/trust/m1'), b.admin('site/trust/m1', 404)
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
    os.remove(data + '/closed'), os.chmod(b.home + '/m1/password', 0o644), since(done=now - 2 * 86400)
    b.check(cron() == 1 and 'chmod 600' in open(b.home + '/m1/state/respaldo.log').read(), 'a password that others can read stops only its own app')
    os.chmod(b.home + '/m1/password', 0o600), write(config, 'x')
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
    leave_free(b.srv, 3), b.ask('POST', '/site/run/begin', BEGIN)
    answers = []
    for size in range(2 * MB, 4 * MB, 64 << 10):  # one of them fails only with its last bytes
        piece = os.urandom(size)
        name = hashlib.sha256(piece).hexdigest()
        path = f'{b.srv}/apps/site/data/{name[:2]}/{name}'
        answers.append((b.ask('POST', f'/site/data/{name}', piece), os.path.exists(path) and os.path.getsize(path) == size))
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
    b.check([(x['backup'], x['label'], x['machine']) for x in b.backups()] == [(1, 'before deploy', 'm1')], 'the label is saved')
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


def rules(b):
    """Two backups at once, unreadable files, and a server that disappears."""
    fresh = b.spawn([b.bin + '/respaldo', '--config', b.home + '/new/config.toml', 'keygen'], stdin=subprocess.DEVNULL, stderr=subprocess.PIPE)
    b.check('respaldo terms --accept' in fresh.communicate()[1] and fresh.returncode == 1, 'the agent does nothing until the terms are accepted')
    server = subprocess.run([b.bin + '/respaldo-vault', '--data', b.dir + '/x', '--config', '/dev/null'], capture_output=True, text=True)
    b.check('--accept-terms' in server.stderr and server.returncode == 1 and not os.path.exists(b.dir + '/x'), 'the vault does not start until the terms are accepted')
    [blob(f'{b.home}/data/{i}.bin', 60, i) for i in range(5)]
    b.setup(apps=(('m1', 'site'), ('m2', 'site')), init=False)
    b.check(b.ask('POST', '/site/') == 200 and b.ask('POST', '/site/', machine='m2') == 409, 'while one machine creates an app, another one cannot')
    b.ask('POST', f"/site/keys/{hashlib.sha256(b'key').hexdigest()}", b'key')  # and then it was interrupted
    both = [b.agent('init', 'site', machine=m, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) for m in ('m1', 'm2')]
    b.check([p.wait() for p in both] == [0, 1], 'of two machines that create it at once, one succeeds')
    b.check(len(os.listdir(b.srv + '/apps/site/keys')) == 1 and b.restic('cat', 'config').returncode == 0, 'the app can be opened')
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
    b.kill_vault(), write(b.srv + '/state/site.run', '{"machine": "m2", "before": []}'), b.start_vault()
    b.check(p.wait(60) == 1 and 'another machine' in p.stderr.read(), 'a machine that was silent for too long and lost its turn stops at once, and says why')
    b.run('now', 'site', machine='m2', code=3)


SCENARIOS = {f.__name__.replace('_', '-'): f for f in (attack, killed, stopped, server_dies, confirmed, signed, copied_key, retention, space, databases, schedule, full_disk, full_server, slow_connection, restore, rules)}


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
