import { usePage } from '@inertiajs/react';
import { useState } from 'react';

import { AppChoices } from '@/components/app-choices';
import { ConfirmedAction } from '@/components/confirmed-action';
import { LinkCommand } from '@/components/link-command';
import { Button, LinkButton, SmallButton } from '@/components/ui/button';
import { Field } from '@/components/ui/field';
import { AppLayout } from '@/layouts/app-layout';
import { useColours } from '@/lib/colours';
import { nameOf, useDates } from '@/lib/format';
import type { Machine } from '@/types';

/** Cron runs every 5 minutes. */
const LATE_MS = 15 * 60_000;

const Facts = ({ machine }: { machine: Machine }) => {
    const { moment } = useDates();
    const { reported_ms: reported } = machine;
    const isLate = reported !== null && Date.now() - reported > LATE_MS;
    const facts = [
        ['Cron last ran', reported === null ? 'Never' : `${moment(reported)}${isLate ? ', this is late' : ''}`],
        ['System', machine.report?.system ?? 'Not told yet'],
        ['Version', machine.report?.version ?? 'Not told yet'],
    ];
    return (
        <dl className="grid gap-x-6 gap-y-2 sm:grid-cols-3">
            {facts.map(([name, value]) => (
                <div key={name}>
                    <dt className="text-sm text-muted">{name}</dt>
                    <dd className="font-bold">{value}</dd>
                </div>
            ))}
            <div className="sm:col-span-3">
                <dt className="text-sm text-muted">Fingerprint</dt>
                <dd className="font-mono text-sm break-all">{machine.fingerprint}</dd>
            </div>
            {(reported === null || isLate) && (
                <p className="font-semibold text-alert sm:col-span-3">
                    Without cron it makes no backups by itself. Run respaldo doctor there to see what is wrong.
                </p>
            )}
        </dl>
    );
};

const MachineCard = ({ machine }: { machine: Machine }) => {
    const colourOf = useColours();
    const name = nameOf(machine.id);
    const [apps, setApps] = useState(machine.apps.map(nameOf));
    const [open, setOpen] = useState<'apps' | 'revoke'>();
    const close = () => setOpen(undefined);
    return (
        <li className="outline-block grid content-start gap-4 p-5">
            <h2 className="heading text-xl break-words">{name}</h2>
            <Facts machine={machine} />
            <ul className="flex flex-wrap gap-2">
                {machine.apps.map(nameOf).map((app) => (
                    <li
                        key={app}
                        className={`${colourOf(app)} rounded border-2 border-night px-2 text-sm font-bold text-night`}
                    >
                        {app}
                    </li>
                ))}
                {machine.apps.length === 0 && <li>No apps yet</li>}
            </ul>
            <div className="flex flex-wrap gap-2">
                <SmallButton onClick={() => setOpen('apps')}>Choose apps</SmallButton>
                <SmallButton onClick={() => setOpen('revoke')}>Revoke</SmallButton>
            </div>
            {open === 'apps' && (
                <ConfirmedAction
                    title={`Apps of ${name}`}
                    button="Save"
                    method="put"
                    action={`/machines/${name}`}
                    data={{ apps }}
                    onClose={close}
                >
                    <AppChoices chosen={apps} onChange={setApps} />
                </ConfirmedAction>
            )}
            {open === 'revoke' && (
                <ConfirmedAction
                    title={`Revoke ${name}?`}
                    button={`Revoke ${name}`}
                    method="delete"
                    action={`/machines/${name}`}
                    onClose={close}
                >
                    <p>
                        It cannot make or read backups any more. The backups it made stay. To use it again, link it
                        again.
                    </p>
                </ConfirmedAction>
            )}
        </li>
    );
};

const NewToken = ({ onClose }: { onClose: () => void }) => {
    const [name, setName] = useState('');
    const [apps, setApps] = useState<string[]>([]);

    return (
        <ConfirmedAction
            title="A token for a script"
            button="Make the token"
            method="post"
            action="/tokens"
            data={{ name, apps }}
            onClose={onClose}
        >
            <p>For a machine that sets itself up. Whoever has the token can link one machine with it.</p>
            <Field
                label="Name of the machine"
                hint="Small letters, digits and dashes, such as web-1."
                required
                value={name}
                onChange={(event) => setName(event.target.value)}
            />
            <AppChoices chosen={apps} onChange={setApps} />
        </ConfirmedAction>
    );
};

export default function Index() {
    const machines = usePage().props.shelf?.machines;
    const { token } = usePage().flash;
    const [isMakingToken, setIsMakingToken] = useState(false);
    return (
        <AppLayout>
            <div className="grid gap-7">
                <div className="flex flex-wrap items-end gap-3">
                    <h1 className="heading min-w-60 flex-1 text-[clamp(32px,4.4vw,60px)]">Machines</h1>
                    <Button variant="quiet" onClick={() => setIsMakingToken(true)}>
                        Token for a script
                    </Button>
                    <LinkButton variant="primary" href="/machines/link">
                        Link a machine
                    </LinkButton>
                </div>
                {token !== undefined && (
                    <div className="outline-block grid scheme-light gap-3 bg-yellow p-4 text-ink">
                        <p>This works once, for an hour, and is not shown again. Run it on the machine:</p>
                        <LinkCommand token={token} />
                    </div>
                )}
                {machines?.length === 0 && token === undefined && (
                    <div className="grid max-w-[640px] gap-4">
                        <p>None yet. Run this on the machine you want to back up:</p>
                        <LinkCommand />
                    </div>
                )}
                <ul className="grid gap-5 xl:grid-cols-2">
                    {machines?.map((machine) => (
                        <MachineCard key={machine.id} machine={machine} />
                    ))}
                </ul>
            </div>
            {isMakingToken && <NewToken onClose={() => setIsMakingToken(false)} />}
        </AppLayout>
    );
}
