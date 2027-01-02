import { router } from '@inertiajs/react';
import { useSyncExternalStore } from 'react';

import type { Picked } from '@/lib/picked';
import { ask, Problem } from '@/lib/request';

/** So many pieces are read, checked and sent at the same time. Each is in the memory until then. */
const AT_ONCE = 3;
const FIRST_WAIT_MS = 2000;
const LONGEST_WAIT_MS = 60_000;

/** An upload that the vault waits for. */
export type OpenUpload = {
    id: string;
    label: string;
    files: number;
    size: number;
    pieces: number;
    arrived: number;
    problem: string | null;
};

type FileFacts = { path: string; size: number; time_ms: number };
type Status =
    | { piece_size: number; first: number; until: number; here: number[]; problem: string | null }
    | { backup: number };
type Piece = { number: number; file: File; from: number; to: number };

export type Sending = {
    id: string;
    label: string;
    size: number;
    /** The vault saves what it has: when `waiting` it then takes more, and when `checking` that was all. */
    state: 'sending' | 'waiting' | 'checking' | 'paused' | 'stopped' | 'done';
    sent: number;
    secondsLeft?: number;
    /** Why it waits or has stopped. */
    problem?: string;
    backup?: number;
};

const factsOf = ({ path, file }: Picked): FileFacts => ({
    path,
    size: file.size,
    time_ms: Math.max(file.lastModified, 0),
});

const hex = (bytes: ArrayBuffer) =>
    Array.from(new Uint8Array(bytes), (byte) => byte.toString(16).padStart(2, '0')).join('');

/** The pieces of all files are counted together. An empty file has none. */
function piecesOf(files: File[], pieceSize: number): Piece[] {
    const pieces: Piece[] = [];
    for (const file of files) {
        for (let from = 0; from < file.size; from += pieceSize) {
            pieces.push({ number: pieces.length, file, from, to: Math.min(from + pieceSize, file.size) });
        }
    }
    return pieces;
}

/** One upload that goes on while other pages are open. */
class Upload {
    facts: Sending;
    readonly #files: File[];
    readonly #changed: () => void;
    #control = new AbortController();
    /** Bytes on their way, by the number of the piece. */
    readonly #moving = new Map<number, number>();
    #saved = 0;
    #ticket?: Promise<string>;

    constructor(id: string, label: string, files: File[], changed: () => void) {
        const size = files.reduce((sum, file) => sum + file.size, 0);
        this.facts = { id, label, size, state: 'paused', sent: 0 };
        this.#files = files;
        this.#changed = changed;
    }

    #tell(facts: Partial<Sending>) {
        this.facts = { ...this.facts, ...facts };
        this.#changed();
    }

    pause() {
        this.#control.abort();
        this.#tell({ state: 'paused', problem: undefined, secondsLeft: undefined });
    }

    async start() {
        this.#control = new AbortController();
        const { signal } = this.#control;
        this.#tell({ state: 'sending', problem: undefined });
        try {
            const backup = await this.#sendAll(signal);
            this.#tell({ state: 'done', sent: this.facts.size, backup, problem: undefined, secondsLeft: undefined });
            router.reload();
        } catch (error) {
            if (signal.aborted) return;
            this.#control.abort(); // the other pieces
            this.#tell({ state: 'stopped', problem: (error as Error).message, secondsLeft: undefined });
        }
    }

    /** Asks what is missing and sends it, until the vault has made a backup of it. */
    async #sendAll(signal: AbortSignal): Promise<number> {
        let wait = FIRST_WAIT_MS;
        for (;;) {
            const status = await this.#withTicket(signal, (ticket) => ask<Status>(ticket, { signal }));
            if ('backup' in status) return status.backup;
            const pieces = piecesOf(this.#files, status.piece_size);
            const here = new Set(status.here);
            const isThere = ({ number }: Piece) => number < status.first || here.has(number);
            const missing = pieces.filter((piece) => !isThere(piece));
            this.#saved = pieces.filter(isThere).reduce((sum, { from, to }) => sum + to - from, 0);
            const wanted = missing.filter(({ number }) => number < status.until);
            if (wanted.length > 0) {
                await this.#sendPieces(wanted, signal);
                wait = FIRST_WAIT_MS;
                continue;
            }
            this.#tell({
                state: missing.length > 0 ? 'waiting' : 'checking',
                sent: this.#saved,
                problem: status.problem ?? undefined,
                secondsLeft: undefined,
            });
            await sleep(wait, signal);
            wait = Math.min(wait * 2, LONGEST_WAIT_MS);
        }
    }

    async #sendPieces(missing: Piece[], signal: AbortSignal) {
        const [startedAt, before] = [Date.now(), this.#saved];
        const tell = () => {
            const sent = this.#saved + [...this.#moving.values()].reduce((sum, bytes) => sum + bytes, 0);
            const perSecond = (sent - before) / ((Date.now() - startedAt) / 1000);
            this.#tell({
                state: 'sending',
                sent,
                secondsLeft: perSecond > 0 ? (this.facts.size - sent) / perSecond : undefined,
            });
        };
        const queue = missing.values();
        const work = async () => {
            for (const piece of queue) {
                await this.#send(piece, signal, tell);
                this.#moving.delete(piece.number);
                this.#saved += piece.to - piece.from;
                tell();
            }
        };
        this.#moving.clear();
        tell();
        await Promise.all(Array.from({ length: AT_ONCE }, work));
    }

    async #send({ number, file, from, to }: Piece, signal: AbortSignal, tell: () => void) {
        const data = await file
            .slice(from, to)
            .arrayBuffer()
            .catch(() => {
                throw new Error(`${file.name} cannot be read any more. Choose the same files again.`);
            });
        const headers = {
            'Content-Type': 'application/octet-stream',
            'x-respaldo-body': hex(await crypto.subtle.digest('SHA-256', data)),
        };
        await this.#withTicket(signal, (ticket) =>
            ask(`${ticket}/${number}`, {
                method: 'put',
                data: new Blob([data]), // sending the bytes themselves stops the page until all are copied
                headers,
                signal,
                onUploadProgress: ({ loaded }) => {
                    this.#moving.set(number, Math.min(loaded, data.byteLength));
                    tell();
                },
            }).catch((error: Problem) => {
                // After a lost answer the upload can be complete already. The next question to the vault tells.
                if (error.status !== 404) throw error;
            }),
        );
    }

    /**
     * Tries until the vault takes it: when nothing can be reached or it is busy a little later, and with a new ticket
     * when the old one has run out.
     */
    async #withTicket<T>(signal: AbortSignal, action: (address: string) => Promise<T>): Promise<T> {
        for (let wait = FIRST_WAIT_MS; ; wait = Math.min(wait * 2, LONGEST_WAIT_MS)) {
            const ticket = (this.#ticket ??= this.#newTicket(signal));
            try {
                const answer = await action(await ticket);
                if (this.facts.problem !== undefined) this.#tell({ problem: undefined });
                return answer;
            } catch (error) {
                const isOld = error instanceof Problem && error.status === 403;
                if (isOld || (await ticket.catch(() => undefined)) === undefined) {
                    if (this.#ticket === ticket) this.#ticket = undefined; // the others may have a new one already
                }
                signal.throwIfAborted();
                if (!(error instanceof Problem) || ![0, 403, 502, 503, 504].includes(error.status)) throw error;
                if (wait > FIRST_WAIT_MS) {
                    this.#tell({
                        problem: 'The server cannot be reached or is busy. This page tries again by itself.',
                    });
                }
                await sleep(wait, signal);
            }
        }
    }

    async #newTicket(signal: AbortSignal): Promise<string> {
        const address = `/archives/uploads/${this.facts.id}/tickets`;
        const { ticket } = await ask<{ ticket: string }>(address, { method: 'post', signal });
        return `/-/uploads/${ticket}`;
    }
}

const sleep = (ms: number, signal: AbortSignal) =>
    new Promise<void>((resolve, reject) => {
        const stop = () => {
            clearTimeout(timer);
            reject(signal.reason);
        };
        const timer = setTimeout(() => {
            signal.removeEventListener('abort', stop);
            resolve();
        }, ms);
        signal.addEventListener('abort', stop);
    });

let uploads: Upload[] = [];
let shown: Sending[] = [];
const listeners = new Set<() => void>();

const warn = (event: BeforeUnloadEvent) => event.preventDefault();

const changed = () => {
    shown = uploads.map(({ facts }) => facts);
    const isBusy = shown.some(({ state }) => state === 'sending' || state === 'waiting');
    // A browser asks before it closes the page, for as long as there is a listener.
    if (isBusy) window.addEventListener('beforeunload', warn);
    else window.removeEventListener('beforeunload', warn);
    for (const listener of listeners) listener();
};

const begin = (id: string, label: string, files: File[]) => {
    const upload = new Upload(id, label, files, changed);
    uploads = [...uploads.filter(({ facts }) => facts.id !== id), upload];
    void upload.start();
};

export async function startUpload(label: string, picked: Picked[]) {
    const { id } = await ask<{ id: string }>('/archives/uploads', {
        method: 'post',
        data: { label, files: picked.map(factsOf) },
    });
    begin(
        id,
        label,
        picked.map(({ file }) => file),
    );
}

/** Goes on with an upload after the browser was closed, when somebody chose the same files again. */
export async function continueUpload({ id, label }: OpenUpload, picked: Picked[]) {
    const wanted = await ask<FileFacts[]>(`/archives/uploads/${id}`);
    const byFacts = new Map(picked.map((one) => [JSON.stringify(factsOf(one)), one.file]));
    const files = wanted.map(({ path, size, time_ms }) => byFacts.get(JSON.stringify({ path, size, time_ms })));
    const missing = wanted.filter((_, index) => files[index] === undefined);
    if (missing.length > 0) {
        const more = missing.length > 1 ? ` and ${missing.length - 1} more` : '';
        throw new Error(`These are not the same files. ${missing[0].path}${more} is missing or was changed.`);
    }
    begin(
        id,
        label,
        files.filter((file) => file !== undefined),
    );
}

const find = (id: string) => uploads.find(({ facts }) => facts.id === id);

export const pauseUpload = (id: string) => find(id)?.pause();

export const resumeUpload = (id: string) => void find(id)?.start();

export function forgetUpload(id: string) {
    find(id)?.pause();
    uploads = uploads.filter(({ facts }) => facts.id !== id);
    changed();
}

/** The uploads of this browser tab. */
export const useUploads = (): Sending[] =>
    useSyncExternalStore(
        (listener) => {
            listeners.add(listener);
            return () => listeners.delete(listener);
        },
        () => shown,
    );

// Whoever signs in next must not see them, and nothing is sent for somebody who has left.
router.on('navigate', ({ detail }) => {
    if (detail.page.props.user === null) shown.forEach(({ id }) => forgetUpload(id));
});
