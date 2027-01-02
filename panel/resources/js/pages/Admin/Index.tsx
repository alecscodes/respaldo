import { Form, router, usePage } from '@inertiajs/react';
import { useState } from 'react';

import { ConfirmedAction } from '@/components/confirmed-action';
import { CopyBox } from '@/components/copy-box';
import { type Offsite, OffsiteCopy } from '@/components/offsite';
import { Section } from '@/components/section';
import { Button, SmallButton } from '@/components/ui/button';
import { Field } from '@/components/ui/field';
import { SidePanel } from '@/components/ui/side-panel';
import { AppLayout } from '@/layouts/app-layout';
import { BYTES_PER_MB, MB_PER_GB, countOf, formatBytes, useDates } from '@/lib/format';

type Account = {
    name: string;
    is_admin: boolean;
    is_closed: boolean;
    used: number;
    limit_mb: number | null;
    apps: number;
    machines: number;
};
type Invitation = { id: number; limit_gb: number | null; expires_at: string; address: string };
type Server = {
    version: string;
    started_ms: number;
    disk: { free: number; total: number; reserve: number };
    offsite: Offsite | null;
    is_kit_kept: boolean;
    panel_copied_at: string | null;
};
type Props = { accounts: Account[]; links: Invitation[]; server: Server | null };

const options = { preserveScroll: true };

const ServerFacts = ({ server }: { server: Server }) => {
    const { moment } = useDates();
    const { free, total, reserve } = server.disk;
    return (
        <Section title={`${formatBytes(free)} free of ${formatBytes(total)}`}>
            <div className="outline-block flex h-12 overflow-hidden" aria-hidden="true">
                <span className="border-r-2 border-night bg-orange" style={{ width: `${(1 - free / total) * 100}%` }} />
            </div>
            <p>
                New backups are refused when less than {formatBytes(reserve)} is free. The vault is version{' '}
                {server.version}, and has been running since {moment(server.started_ms)}.
            </p>
        </Section>
    );
};

const LimitPanel = ({ account, onClose }: { account: Account; onClose: () => void }) => (
    <SidePanel title={`Limit of ${account.name}`} onClose={onClose}>
        <Form
            action={`/admin/users/${account.name}/limit`}
            method="put"
            options={options}
            onSuccess={onClose}
            className="grid gap-4"
        >
            {({ errors, processing }) => (
                <>
                    <Field
                        label="GB for all apps together"
                        hint="Leave it empty for no limit. Above it, new backups are refused. Nothing is deleted."
                        name="limit_gb"
                        type="number"
                        min={1}
                        max={1_000_000}
                        defaultValue={account.limit_mb === null ? '' : account.limit_mb / MB_PER_GB}
                        error={errors.limit_gb}
                    />
                    <Button type="submit" variant="primary" disabled={processing}>
                        Save
                    </Button>
                </>
            )}
        </Form>
    </SidePanel>
);

const AccountRow = ({ account, isVaultThere }: { account: Account; isVaultThere: boolean }) => {
    const { user } = usePage().props;
    const [open, setOpen] = useState<'limit' | 'closing'>();
    const close = () => setOpen(undefined);
    const limit = account.limit_mb === null ? 'no limit' : `of ${formatBytes(account.limit_mb * BYTES_PER_MB)}`;
    return (
        <li className="flex flex-wrap items-center gap-x-4 gap-y-2 border-b-2 border-soft px-1 py-3">
            <span className="min-w-40 flex-1">
                <b className="heading">{account.name}</b>
                {account.is_admin && ', administrator'}
                {account.is_closed && ', closed'}
            </span>
            {isVaultThere && (
                <>
                    <span className="min-w-52">
                        <b>{formatBytes(account.used)}</b> {limit}
                        <span className="block text-sm text-muted">
                            {countOf(account.apps, 'app')}, {countOf(account.machines, 'machine')}
                        </span>
                    </span>
                    <SmallButton onClick={() => setOpen('limit')} aria-label={`Limit of ${account.name}`}>
                        Limit
                    </SmallButton>
                </>
            )}
            {account.is_closed && (
                <SmallButton onClick={() => router.delete(`/admin/users/${account.name}/closing`, options)}>
                    Open again
                </SmallButton>
            )}
            {!account.is_closed && account.name !== user?.name && (
                <SmallButton onClick={() => setOpen('closing')} aria-label={`Close ${account.name}`}>
                    Close
                </SmallButton>
            )}
            {open === 'limit' && <LimitPanel account={account} onClose={close} />}
            {open === 'closing' && (
                <ConfirmedAction
                    title={`Close ${account.name}?`}
                    button={`Close ${account.name}`}
                    method="delete"
                    action={`/admin/users/${account.name}`}
                    onClose={close}
                >
                    <p>
                        {account.name} cannot sign in any more. The machines go on and all backups stay. You can open
                        the user again.
                    </p>
                </ConfirmedAction>
            )}
        </li>
    );
};

export default function Index({ accounts, links, server }: Props) {
    const { moment } = useDates();
    return (
        <AppLayout>
            <div className="grid gap-10">
                <h1 className="heading text-[clamp(32px,4.4vw,60px)]">Server</h1>
                {server !== null && (
                    <>
                        <ServerFacts server={server} />
                        <OffsiteCopy
                            offsite={server.offsite}
                            isKitKept={server.is_kit_kept}
                            panelCopiedAt={server.panel_copied_at}
                        />
                    </>
                )}
                <Section title={countOf(accounts.length, 'user')}>
                    <p>You see how much everybody uses, and not what is in their backups.</p>
                    <ul className="border-t-2 border-soft">
                        {accounts.map((account) => (
                            <AccountRow key={account.name} account={account} isVaultThere={server !== null} />
                        ))}
                    </ul>
                </Section>
                <Section title="Invite somebody">
                    <Form
                        action="/admin/invitations"
                        method="post"
                        options={options}
                        resetOnSuccess
                        className="grid justify-items-start gap-4"
                    >
                        {({ errors, processing }) => (
                            <>
                                <Field
                                    label="Limit in GB"
                                    hint="Leave it empty for no limit."
                                    name="limit_gb"
                                    type="number"
                                    min={1}
                                    max={1_000_000}
                                    error={errors.limit_gb}
                                />
                                <Button type="submit" variant="primary" disabled={processing}>
                                    Make a link
                                </Button>
                            </>
                        )}
                    </Form>
                    <ul className="grid gap-4">
                        {links.map((link) => (
                            <li key={link.id} className="grid gap-2">
                                <p className="flex flex-wrap items-center gap-3">
                                    <span className="flex-1">
                                        For one person, until {moment(link.expires_at)}
                                        {link.limit_gb !== null && `, up to ${link.limit_gb} GB`}
                                    </span>
                                    <SmallButton
                                        onClick={() => router.delete(`/admin/invitations/${link.id}`, options)}
                                    >
                                        Take it back
                                    </SmallButton>
                                </p>
                                <CopyBox text={link.address} />
                            </li>
                        ))}
                    </ul>
                </Section>
            </div>
        </AppLayout>
    );
}
