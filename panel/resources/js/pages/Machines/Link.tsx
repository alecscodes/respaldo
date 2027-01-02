import { router, usePage } from '@inertiajs/react';
import { type SubmitEvent, useState } from 'react';

import { AppChoices } from '@/components/app-choices';
import { ConfirmedAction } from '@/components/confirmed-action';
import { LinkCommand } from '@/components/link-command';
import { Button } from '@/components/ui/button';
import { Field, FieldError } from '@/components/ui/field';
import { AppLayout } from '@/layouts/app-layout';
import { nameOf } from '@/lib/format';

type Visit = { name: string; system: string; address: string; fingerprint: string };
type Props = { code: string; visit: Visit | null };

/** Without the dash that makes it easier to read. */
const plain = (text: string) =>
    text
        .toUpperCase()
        .replaceAll(/[^A-Z0-9]/g, '')
        .slice(0, 8);
const grouped = (code: string) => (code.length > 4 ? `${code.slice(0, 4)}-${code.slice(4)}` : code);

const Visitor = ({ code, visit }: { code: string; visit: Visit }) => {
    const machines = usePage().props.shelf?.machines ?? [];
    const [name, setName] = useState(visit.name);
    const [apps, setApps] = useState<string[]>([]);
    const [isLinking, setIsLinking] = useState(false);
    const isKnown = machines.some((machine) => nameOf(machine.id) === name);

    return (
        <>
            <form
                className="grid gap-5"
                onSubmit={(event) => {
                    event.preventDefault();
                    setIsLinking(true);
                }}
            >
                <div className="outline-block grid scheme-light gap-3 bg-mint p-4 text-ink">
                    <p>
                        This machine is waiting: <b>{visit.name}</b>, {visit.system}
                        {visit.address !== '' && `, from ${visit.address}`}.
                    </p>
                    <p>Compare this fingerprint with the one in the terminal. If one letter is different, stop.</p>
                    <p className="heading text-lg break-all">{visit.fingerprint}</p>
                </div>
                <Field
                    label="Name of the machine"
                    hint="Small letters, digits and dashes, such as web-1."
                    required
                    value={name}
                    onChange={(event) => setName(event.target.value)}
                />
                {isKnown && (
                    <p className="font-semibold text-alert">
                        You already have a machine called {name}. This one takes its place, and the old one stops
                        working.
                    </p>
                )}
                <AppChoices chosen={apps} onChange={setApps} />
                <div>
                    <Button type="submit" variant="primary">
                        The fingerprint is the same
                    </Button>
                </div>
            </form>
            {isLinking && (
                <ConfirmedAction
                    title={`Link ${name}?`}
                    button={`Link ${name}`}
                    method="post"
                    action="/machines"
                    data={{ code, name, apps }}
                    onClose={() => setIsLinking(false)}
                >
                    <p>It can then make backups in your account.</p>
                </ConfirmedAction>
            )}
        </>
    );
};

export default function Link({ code, visit }: Props) {
    const { errors } = usePage().props;
    const [typed, setTyped] = useState(code);

    const look = (event: SubmitEvent) => {
        event.preventDefault();
        router.get('/machines/link', { code: typed }, { preserveState: true });
    };

    return (
        <AppLayout>
            <div className="grid max-w-[620px] gap-6">
                <h1 className="heading text-[clamp(32px,4.4vw,60px)]">Link a machine</h1>
                <p>Run this on the machine, then type the code you see in the terminal.</p>
                <LinkCommand />
                <form onSubmit={look} className="grid gap-4">
                    <input
                        aria-label="Code"
                        className="outline-block heading min-h-[74px] w-full scheme-light bg-yellow text-center text-[38px] text-ink placeholder:text-ink/60"
                        placeholder="KM4T-7TXB"
                        autoComplete="off"
                        spellCheck={false}
                        required
                        value={grouped(typed)}
                        onChange={(event) => setTyped(plain(event.target.value))}
                    />
                    <p className="text-muted">The code works once, for 10 minutes.</p>
                    <FieldError>{errors.code}</FieldError>
                    {code !== '' && visit === null && (
                        <FieldError>
                            No machine shows this code now. Check it, or run the command again for a new one.
                        </FieldError>
                    )}
                    {(visit === null || typed !== code) && (
                        <div>
                            <Button type="submit" variant="primary" disabled={typed.length !== 8}>
                                Look for the machine
                            </Button>
                        </div>
                    )}
                </form>
                {visit !== null && typed === code && <Visitor key={code} code={code} visit={visit} />}
            </div>
        </AppLayout>
    );
}
