// A real vault, a real panel with an empty database and real machines, in a folder of their own.
const { spawn } = require('node:child_process');
const { createHmac } = require('node:crypto');
const fs = require('node:fs');
const http = require('node:http');
const os = require('node:os');
const path = require('node:path');

const PANEL = path.resolve(__dirname, '../..');
const ROOT = path.dirname(PANEL);
const BIN = process.env.RESPALDO_BIN ?? `${ROOT}/target/x86_64-unknown-linux-musl/release`;
const RESTIC = process.env.RESPALDO_RESTIC ?? `${ROOT}/.bin/restic`;
const PANEL_BIN = process.env.RESPALDO_PANEL ?? `${PANEL}/target/release/respaldo-panel`;

const folder = fs.mkdtempSync(path.join(process.env.RESPALDO_WORK ?? os.tmpdir(), 'respaldo-panel-'));
const socket = `${folder}/panel.sock`;
const COPY = `${folder}/panel-copy`;
const running = [];
const proxies = [];

/** Starts a program and waits for a line of it. `ended` is for a program that ends by itself. */
function start(program, args, options, pattern) {
    const child = spawn(program, args, { ...options, stdio: ['ignore', 'pipe', 'pipe'] });
    running.push(child);
    const ended = new Promise((resolve) => child.on('exit', resolve));
    return new Promise((resolve, reject) => {
        let text = '';
        const read = (piece) => {
            text += piece;
            const found = text.match(pattern);
            if (found) resolve({ found, ended });
        };
        child.stdout.on('data', read);
        child.stderr.on('data', read);
        child.on('exit', (code) => reject(new Error(`${program} ${args.join(' ')} ended with ${code}:\n${text}`)));
    });
}

function run(program, args, options) {
    return new Promise((resolve, reject) => {
        const child = spawn(program, args, { ...options, stdio: ['ignore', 'pipe', 'pipe'] });
        let text = '';
        child.stdout.on('data', (piece) => (text += piece));
        child.stderr.on('data', (piece) => (text += piece));
        child.on('exit', (code) =>
            code === 0 || options?.mayFail
                ? resolve(text)
                : reject(new Error(`${args.join(' ')} ended with ${code}:\n${text}`)),
        );
    });
}

async function startVault({ port = 7801 } = {}) {
    fs.mkdirSync(`${folder}/vault`, { recursive: true });
    for (const own of [COPY, `${folder}/settings`]) fs.mkdirSync(own, { recursive: true });
    fs.writeFileSync(`${folder}/settings/vault.json`, '{"reserve_mb": 0}');
    const vault = [
        '--data',
        `${folder}/vault`,
        '--config',
        `${folder}/settings/vault.json`,
        '--listen',
        `127.0.0.1:${port}`,
    ];
    await start(
        `${BIN}/respaldo-vault`,
        [...vault, '--restic', RESTIC, '--accept-terms', '--panel', socket, '--panel-data', COPY],
        {},
        /listening/,
    );
    return running.at(-1);
}

const environment = (port, url, database) => ({
    ...process.env,
    APP_NAME: 'Respaldo',
    APP_ENV: 'production',
    APP_URL: url,
    SERVER_HOST: '127.0.0.1',
    SERVER_PORT: String(port),
    DATABASE_URL: `sqlite://${database}?mode=rwc&journal_mode=wal`,
    CACHE_STORE: 'database',
    SESSION_DRIVER: 'database',
    RESPALDO_COPY_FOLDER: COPY,
    RESPALDO_VAULT_SOCKET: socket,
});

/**
 * Sends `/-/` to the vault and everything else to the panel, as Caddy does. Only as many pieces of uploads as `lets`
 * get through, and `pieces` are the numbers of those that the vault took. The answer for the piece `late` is the one
 * that comes when it was sent again after the upload was complete.
 */
async function startProxy(port, panel, vault) {
    const proxy = { lets: Infinity, pieces: [] };
    const server = http.createServer((request, answer) => {
        const { method, url: path, headers } = request;
        const isPiece = method === 'PUT' && path.startsWith('/-/');
        if (isPiece && proxy.lets-- <= 0) return request.socket.destroy();
        const to = { host: '127.0.0.1', port: path.startsWith('/-/') ? vault : panel, method, path, headers };
        const onward = http.request(to, (found) => {
            if (isPiece && found.statusCode === 200) proxy.pieces.push(Number(path.split('/').at(-1)));
            const isLate = isPiece && path.endsWith(`/${proxy.late}`);
            answer.writeHead(isLate ? 404 : found.statusCode, found.headers);
            found.pipe(answer);
        });
        onward.on('error', () => answer.destroy());
        answer.on('close', () => onward.destroy());
        request.pipe(onward);
    });
    proxies.push(server);
    await new Promise((resolve) => server.listen(port, '127.0.0.1', resolve));
    return proxy;
}

/** Gives the address and the code that makes the first administrator, if there is none. */
async function startPanel({ port = 7802, vault = 7801, data = `${folder}/panel` } = {}) {
    const url = `http://127.0.0.1:${port + 100}`;
    const options = { cwd: data, env: environment(port, url, `${data}/panel.sqlite`) };
    fs.mkdirSync(data);
    fs.symlinkSync(`${PANEL}/public`, `${data}/public`); // the panel needs nothing else beside it
    const proxy = await startProxy(port + 100, port, vault);
    await run(PANEL_BIN, ['migrate', '--force'], options);
    const code = (await run(PANEL_BIN, ['setup:code'], options)).trim();
    await start(PANEL_BIN, ['serve'], options, new RegExp(String(port)));
    return { url, code, options, proxy };
}

/** A machine with something to back up. */
async function newMachine(name, settings) {
    const home = `${folder}/${name}`;
    fs.mkdirSync(home, { mode: 0o700 });
    fs.writeFileSync(`${home}/config.toml`, `state_dir = "state"\n${settings(home)}`);
    const options = { cwd: home, env: { HOME: home, PATH: `${path.dirname(RESTIC)}:/usr/bin:/bin` } };
    const args = (...rest) => ['--config', `${home}/config.toml`, ...rest];
    const machine = {
        home,
        run: (...rest) => run(`${BIN}/respaldo`, args(...rest), options),
        mayFail: (...rest) => run(`${BIN}/respaldo`, args(...rest), { ...options, mayFail: true }),
        start: (pattern, ...rest) => start(`${BIN}/respaldo`, args(...rest), options, pattern),
    };
    await machine.run('terms', '--accept');
    return machine;
}

/** The code that an authenticator app shows for a key. */
function codeOf(key, time = Date.now()) {
    const letters = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567';
    const bits = [...key.replaceAll(/[^A-Z2-7]/g, '')].map((letter) =>
        letters.indexOf(letter).toString(2).padStart(5, '0'),
    );
    const bytes = bits
        .join('')
        .match(/.{8}/g)
        .map((byte) => parseInt(byte, 2));
    const counter = Buffer.alloc(8);
    counter.writeBigUInt64BE(BigInt(Math.floor(time / 30_000)));
    const digest = createHmac('sha1', Buffer.from(bytes)).update(counter).digest();
    const place = digest.at(-1) & 15;
    return String((digest.readUInt32BE(place) & 0x7fffffff) % 1_000_000).padStart(6, '0');
}

function stop() {
    for (const child of running) child.kill();
    for (const server of proxies) server.closeAllConnections();
    fs.rmSync(folder, { recursive: true, force: true });
}

module.exports = { folder, COPY, PANEL_BIN, RESTIC, run, startVault, startPanel, newMachine, codeOf, stop };
