import { http } from '@inertiajs/react';

/** Why there was no answer. The status is 0 when nothing could be reached. */
export class Problem extends Error {
    readonly status: number;

    constructor(status: number, message: string) {
        super(message);
        this.status = status;
    }
}

type Request = Omit<Parameters<ReturnType<typeof http.getClient>['request']>[0], 'url' | 'method'> & {
    method?: 'get' | 'post' | 'put';
};

/** Asks the panel, or the vault under `/-/`. Every problem is told as JSON or as a sentence. */
async function textOf(url: string, { method = 'get', headers, ...request }: Request = {}): Promise<string> {
    try {
        const accept = { Accept: 'application/json', ...headers };
        const { data } = await http.getClient().request({ url, method, headers: accept, ...request });
        return data;
    } catch (error) {
        throw problemOf(error);
    }
}

export async function ask<T>(url: string, request?: Request): Promise<T> {
    const data = await textOf(url, request);
    try {
        return (data === '' ? undefined : JSON.parse(data)) as T;
    } catch {
        // Such as a page of something in between that is not this server.
        throw new Problem(502, 'The answer does not come from this server. Load the page again.');
    }
}

/** Saves a text of the panel as a file, and never the page of a problem in its place. */
export async function saveText(url: string, name: string) {
    const address = URL.createObjectURL(new Blob([await textOf(url)], { type: 'text/plain' }));
    download(address, name);
    URL.revokeObjectURL(address);
}

const problemOf = (error: unknown): Problem => {
    const response = (error as { response?: { status: number; data: string } }).response;
    if (response === undefined) return new Problem(0, 'The server cannot be reached.');
    if (response.status === 401 || response.status === 419) {
        return new Problem(response.status, 'You are signed out. Load the page again.');
    }
    return new Problem(response.status, messageIn(response.data));
};

/** The panel answers with JSON, and the vault with a sentence. */
const messageIn = (data: string): string => {
    try {
        return (JSON.parse(data) as { message: string }).message;
    } catch {
        return `${data.charAt(0).toUpperCase()}${data.slice(1)}.`;
    }
};

/** The browser saves what is at the address, and the page stays. */
export function download(address: string, name = '') {
    const link = document.createElement('a');
    link.href = address;
    link.download = name;
    link.click();
}
