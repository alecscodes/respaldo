export type AppState = 'done' | 'warnings' | 'failed' | 'missing' | 'recording';

export type Retention = { daily: number; weekly: number; monthly: number };

export type Backup = {
    number: number;
    time_ms: number;
    machine: string;
    keep: boolean;
    trashed: { age_ms: number; by: 'owner' | 'retention' } | null;
    label: string | null;
    warnings: boolean;
    /** Nothing while the vault has not listed the files. */
    size: number | null;
    added: number | null;
};

export type App = {
    id: string;
    name: string;
    state: AppState;
    is_critical: boolean;
    space: { used: number; limit: number | null } | null;
    backups: {
        count: number;
        last: Backup | null;
        choice: { retention: Retention | null; limit_mb: number | null; at: string[] };
        removed_ms: number | null;
        asked: string[];
        /** The machines whose key may have been copied, with the last backup of their own. */
        suspects: Record<string, number>;
    };
    notices: { kind: string; text: string }[];
    running: string | null;
};

export type AppReport = {
    paths: string[];
    exclude: string[];
    databases: string[];
    at: string[];
    local: boolean;
    next: number | null;
    late: boolean;
    failures: number;
};

export type Machine = {
    id: string;
    apps: string[];
    fingerprint: string;
    seen_ms: number | null;
    /** When cron last ran there. */
    reported_ms: number | null;
    report: { version: string; system: string; apps: Record<string, AppReport> } | null;
};

export type Shelf = {
    apps: App[];
    machines: Machine[];
    limit_mb: number | null;
    default_retention: Retention;
};

export type User = { name: string; is_admin: boolean; time_zone: string };

declare module '@inertiajs/core' {
    export interface InertiaConfig {
        flashDataType: { toast?: string; token?: string };
        sharedPageProps: {
            user: User | null;
            /** Until then, dangerous actions do not ask for the password again. */
            confirmedUntil: string | null;
            /** Nothing when the vault does not answer. */
            shelf: Shelf | null;
        };
    }
}
