import { router } from '@inertiajs/react';
import { useState } from 'react';

import { ConfirmedAction } from '@/components/confirmed-action';
import { CopyBox } from '@/components/copy-box';
import { Section } from '@/components/section';
import { Button } from '@/components/ui/button';
import { Field, FieldError, SelectField } from '@/components/ui/field';
import { useDates } from '@/lib/format';
import { ask, type Problem } from '@/lib/request';

export type Offsite = { repository: string; last_ms: number | null; problem: string | null; running: boolean };

const KINDS = {
    s3: { name: 'S3', label: 'Address of the bucket', hint: 'Such as https://s3.example.com/bucket' },
    b2: { name: 'Backblaze B2', label: 'Bucket and folder', hint: 'Such as bucket:folder' },
    sftp: { name: 'SFTP', label: 'Server and folder', hint: 'Such as me@example.com:/backups' },
    folder: { name: 'A folder of another disk', label: 'Folder', hint: 'Such as /mnt/copy, on the server itself' },
};
type Kind = keyof typeof KINDS;

/** The SFTP server has to know the vault before it is tried. */
const SftpKey = () => {
    const [key, setKey] = useState<string>();
    const [failure, setFailure] = useState<string>();
    const show = () =>
        ask<{ key: string }>('/admin/offsite/key').then(
            (answer) => setKey(answer.key),
            (error: Problem) => setFailure(error.message),
        );
    return (
        <div className="grid justify-items-start gap-3">
            <p>First put this key into ~/.ssh/authorized_keys on that server.</p>
            {key === undefined ? (
                <Button variant="quiet" onClick={() => void show()}>
                    Show the key
                </Button>
            ) : (
                <CopyBox text={key} />
            )}
            <FieldError>{failure}</FieldError>
        </div>
    );
};

const Choose = ({ onClose }: { onClose: () => void }) => {
    const [kind, setKind] = useState<Kind>('s3');
    const [fields, setFields] = useState({ address: '', key_id: '', key: '', region: '' });
    const { label, hint } = KINDS[kind];
    const hasKeys = kind === 's3' || kind === 'b2';
    const bind = (name: keyof typeof fields) => ({
        value: fields[name],
        onChange: (event: { target: { value: string } }) => setFields({ ...fields, [name]: event.target.value }),
        autoComplete: 'off',
    });
    return (
        <ConfirmedAction
            title="Where should the copy go?"
            button="Try it and copy everything"
            method="put"
            action="/admin/offsite"
            data={{ kind, ...fields }}
            onClose={onClose}
        >
            <SelectField label="Kind" value={kind} onChange={(event) => setKind(event.target.value as Kind)}>
                {Object.entries(KINDS).map(([value, { name }]) => (
                    <option key={value} value={value}>
                        {name}
                    </option>
                ))}
            </SelectField>
            {kind === 'sftp' && <SftpKey />}
            <Field label={label} hint={hint} required {...bind('address')} />
            {hasKeys && (
                <>
                    <Field label="Key ID" required {...bind('key_id')} />
                    <Field
                        label="Secret key"
                        hint="The vault keeps it, and it is never shown again."
                        type="password"
                        required
                        {...bind('key')}
                    />
                </>
            )}
            {kind === 's3' && <Field label="Region" hint="Only if your provider asks for it." {...bind('region')} />}
        </ConfirmedAction>
    );
};

/** Without the kit the copy is worth nothing, so the page asks until somebody says that it is safe. */
const KeepKit = ({ onSave }: { onSave: () => void }) => (
    <div role="alert" className="outline-block grid scheme-light justify-items-start gap-3 bg-orange p-4 text-ink">
        <p className="font-semibold">
            Save the recovery kit now, and keep it somewhere else than on this server. Without it nobody can read the
            copy.
        </p>
        <div className="flex flex-wrap gap-3">
            <Button onClick={onSave}>Download the kit</Button>
            <Button variant="quiet" onClick={() => router.post('/admin/offsite/kit', {}, { preserveScroll: true })}>
                I have kept it
            </Button>
        </div>
    </div>
);

/** It is made every hour. */
const PANEL_LATE_MS = 24 * 60 * 60_000;

/** The vault only takes what the panel has put into its folder. */
const PanelCopy = ({ copiedAt }: { copiedAt: string | null }) => {
    const { moment } = useDates();
    if (copiedAt !== null && Date.now() - Date.parse(copiedAt) < PANEL_LATE_MS) return null;
    return (
        <p role="alert" className="font-semibold text-alert">
            {copiedAt === null
                ? 'This panel is not in the copy yet, with its users and their settings. '
                : `The users and settings in the copy are from ${moment(Date.parse(copiedAt))}. `}
            It is copied every hour, when RESPALDO_COPY_FOLDER is the folder that the vault has as --panel-data. The log
            of the panel says if that did not work.
        </p>
    );
};

type Props = { offsite: Offsite | null; isKitKept: boolean; panelCopiedAt: string | null };

export function OffsiteCopy({ offsite, isKitKept, panelCopiedAt }: Props) {
    const { moment } = useDates();
    const [open, setOpen] = useState<'choose' | 'kit' | 'stop'>();
    const close = () => setOpen(undefined);
    return (
        <Section title="Off-site copy">
            {offsite === null ? (
                <p>
                    There is none. If this server burns or is stolen, all backups are lost. Choose a place somewhere
                    else, and everything is copied there every hour, encrypted.
                </p>
            ) : (
                <>
                    {!isKitKept && <KeepKit onSave={() => setOpen('kit')} />}
                    <p>
                        Everything goes to <b className="break-all">{offsite.repository}</b>, encrypted.{' '}
                        {offsite.last_ms === null
                            ? 'The first copy is not complete yet.'
                            : `The last full copy was made ${moment(offsite.last_ms)}.`}{' '}
                        {offsite.running && 'It copies now.'}
                    </p>
                    {offsite.problem !== null && (
                        <p role="alert" className="font-semibold wrap-anywhere text-alert">
                            It did not work: {offsite.problem}
                        </p>
                    )}
                    <PanelCopy copiedAt={panelCopiedAt} />
                </>
            )}
            <div className="flex flex-wrap gap-3">
                <Button variant={offsite === null ? 'primary' : 'quiet'} onClick={() => setOpen('choose')}>
                    {offsite === null ? 'Choose a place' : 'Choose another place'}
                </Button>
                {offsite !== null && (
                    <>
                        {isKitKept && (
                            <Button variant="quiet" onClick={() => setOpen('kit')}>
                                Recovery kit
                            </Button>
                        )}
                        <Button variant="quiet" onClick={() => setOpen('stop')}>
                            Stop copying
                        </Button>
                    </>
                )}
            </div>
            {open === 'choose' && <Choose onClose={close} />}
            {open === 'kit' && (
                <ConfirmedAction
                    title="Recovery kit of the copy"
                    button="Download it"
                    method="get"
                    action="/admin/offsite/kit"
                    saveAs="respaldo-recovery.txt"
                    onClose={close}
                >
                    <p>
                        A text file with the password of the copy, and how to get everything back on a new server.
                        Whoever has it can read all backups of all accounts.
                    </p>
                </ConfirmedAction>
            )}
            {open === 'stop' && (
                <ConfirmedAction
                    title="Stop copying?"
                    button="Stop copying"
                    method="delete"
                    action="/admin/offsite"
                    onClose={close}
                >
                    <p>What is there stays, but new backups are only on this server.</p>
                </ConfirmedAction>
            )}
        </Section>
    );
}
