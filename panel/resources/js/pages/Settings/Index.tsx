import { Form, Link, router, usePage } from '@inertiajs/react';
import { useState } from 'react';

import { ConfirmedAction } from '@/components/confirmed-action';
import { Row } from '@/components/row';
import { Section } from '@/components/section';
import { Button, LinkButton, SmallButton } from '@/components/ui/button';
import { Field, SelectField } from '@/components/ui/field';
import { AppLayout } from '@/layouts/app-layout';
import { useDates } from '@/lib/format';

type Session = {
    number: number;
    ip_address: string | null;
    user_agent: string | null;
    last_activity: string;
    is_current: boolean;
};

const KINDS = {
    telegram: {
        name: 'Telegram',
        address: 'Number of the chat',
        hint: 'Write to your bot first. @userinfobot tells you the number.',
        token: 'Token of your bot',
    },
    ntfy: {
        name: 'ntfy',
        address: 'Address',
        hint: 'Such as https://ntfy.sh/a-name-nobody-guesses.',
        token: 'Token, if it needs one',
    },
    discord: {
        name: 'Discord',
        address: 'Address of the webhook',
        hint: 'Channel settings, Integrations, Webhooks.',
        token: undefined,
    },
    slack: {
        name: 'Slack',
        address: 'Address of the webhook',
        hint: 'From an app with Incoming Webhooks.',
        token: undefined,
    },
    webhook: {
        name: 'Another webhook',
        address: 'Address',
        hint: 'It gets JSON with a title and a text.',
        token: 'Token, if it needs one',
    },
};

type Channel = { id: number; kind: keyof typeof KINDS; last_error: string | null };
type Preferences = { time_zone: string; quiet_from: string; quiet_until: string };
type Props = { preferences: Preferences; sessions: Session[]; channels: Channel[] };

const TIME_ZONES = Intl.supportedValuesOf('timeZone');
const options = { preserveScroll: true };

const Channels = ({ channels }: { channels: Channel[] }) => {
    const [kind, setKind] = useState<Channel['kind']>('telegram');
    const { address, hint, token } = KINDS[kind];
    return (
        <Section title="Where to tell you">
            {channels.length === 0 && <p>Nowhere yet. If a backup is missing, you only see it here in the panel.</p>}
            <ul>
                {channels.map((channel) => (
                    <Row key={channel.id}>
                        <div className="min-w-40 flex-1">
                            <b>{KINDS[channel.kind].name}</b>
                            {channel.last_error !== null && <p className="text-alert">{channel.last_error}</p>}
                        </div>
                        <SmallButton onClick={() => router.post(`/settings/channels/${channel.id}/test`, {}, options)}>
                            Send a test
                        </SmallButton>
                        <SmallButton onClick={() => router.delete(`/settings/channels/${channel.id}`, options)}>
                            Remove
                        </SmallButton>
                    </Row>
                ))}
            </ul>
            <Form
                key={channels.length}
                action="/settings/channels"
                method="post"
                errorBag="channel"
                options={options}
                className="grid gap-4"
            >
                {({ errors, processing }) => (
                    <>
                        <SelectField
                            label="Add"
                            name="kind"
                            value={kind}
                            onChange={(event) => setKind(event.target.value as Channel['kind'])}
                            error={errors.kind}
                        >
                            {Object.entries(KINDS).map(([value, { name }]) => (
                                <option key={value} value={value}>
                                    {name}
                                </option>
                            ))}
                        </SelectField>
                        <Field
                            label={address}
                            hint={hint}
                            name="address"
                            autoComplete="off"
                            required
                            error={errors.address}
                        />
                        {token !== undefined && (
                            <Field label={token} name="token" type="password" autoComplete="off" error={errors.token} />
                        )}
                        <div>
                            <Button type="submit" variant="primary" disabled={processing}>
                                Add
                            </Button>
                        </div>
                    </>
                )}
            </Form>
        </Section>
    );
};

const Clock = ({ preferences }: { preferences: Preferences }) => (
    <Section title="Your clock">
        <Form action="/settings/preferences" method="put" options={options} className="grid gap-4">
            {({ errors, processing }) => (
                <>
                    <SelectField
                        label="Time zone"
                        name="time_zone"
                        defaultValue={preferences.time_zone}
                        error={errors.time_zone}
                    >
                        {!TIME_ZONES.includes(preferences.time_zone) && <option>{preferences.time_zone}</option>}
                        {TIME_ZONES.map((zone) => (
                            <option key={zone}>{zone}</option>
                        ))}
                    </SelectField>
                    <div className="grid grid-cols-2 gap-4">
                        <Field
                            label="Quiet from"
                            name="quiet_from"
                            type="time"
                            required
                            defaultValue={preferences.quiet_from}
                            error={errors.quiet_from}
                        />
                        <Field
                            label="Quiet until"
                            name="quiet_until"
                            type="time"
                            required
                            defaultValue={preferences.quiet_until}
                            error={errors.quiet_until}
                        />
                    </div>
                    <p className="text-sm text-muted">
                        In between, only what cannot wait is sent: a critical app, a full disk, a copied key, a new
                        machine or a removed app.
                    </p>
                    <div>
                        <Button type="submit" variant="primary" disabled={processing}>
                            Save
                        </Button>
                    </div>
                </>
            )}
        </Form>
    </Section>
);

const Password = () => (
    <Section title="Password">
        <Form
            action="/settings/password"
            method="put"
            errorBag="password"
            options={options}
            resetOnSuccess
            resetOnError
            className="grid gap-4"
        >
            {({ errors, processing }) => (
                <>
                    <Field
                        label="Password now"
                        name="current_password"
                        type="password"
                        autoComplete="current-password"
                        required
                        error={errors.current_password}
                    />
                    <Field
                        label="New password"
                        hint="At least 12 characters."
                        name="password"
                        type="password"
                        autoComplete="new-password"
                        minLength={12}
                        required
                        error={errors.password}
                    />
                    <Field
                        label="New password again"
                        name="password_confirmation"
                        type="password"
                        autoComplete="new-password"
                        required
                        error={errors.password_confirmation}
                    />
                    <div>
                        <Button type="submit" variant="primary" disabled={processing}>
                            Change it
                        </Button>
                    </div>
                </>
            )}
        </Form>
    </Section>
);

const TwoFactor = () => {
    const [isMoving, setIsMoving] = useState(false);
    return (
        <Section title="Two-factor">
            <p>It is on, and cannot be turned off. You can see your recovery codes, or move it to another phone.</p>
            <div className="flex flex-wrap gap-3">
                <LinkButton variant="quiet" href="/settings/recovery-codes">
                    Recovery codes
                </LinkButton>
                <Button variant="quiet" onClick={() => setIsMoving(true)}>
                    Another phone
                </Button>
            </div>
            {isMoving && (
                <ConfirmedAction
                    title="Move to another phone?"
                    button="Set it up again"
                    method="delete"
                    action="/settings/two-factor"
                    onClose={() => setIsMoving(false)}
                >
                    <p>
                        You scan a new code on the next page. The old one, and the old recovery codes, stop working now.
                    </p>
                </ConfirmedAction>
            )}
        </Section>
    );
};

const Sessions = ({ sessions }: { sessions: Session[] }) => {
    const { moment } = useDates();
    return (
        <Section title="Where you are signed in">
            <ul className="border-t-2 border-soft">
                {sessions.map((session) => (
                    <Row key={session.number}>
                        <div className="min-w-0 flex-1">
                            <b>{session.ip_address}</b>, {moment(session.last_activity)}
                            <p className="truncate text-sm text-muted">{session.user_agent}</p>
                        </div>
                        {session.is_current ? (
                            <span className="font-bold">This one</span>
                        ) : (
                            <SmallButton onClick={() => router.delete(`/settings/sessions/${session.number}`, options)}>
                                End it
                            </SmallButton>
                        )}
                    </Row>
                ))}
            </ul>
        </Section>
    );
};

export default function Index({ preferences, sessions, channels }: Props) {
    const { user } = usePage().props;
    return (
        <AppLayout>
            <div className="grid gap-8">
                <div className="flex flex-wrap items-end gap-4">
                    <h1 className="heading min-w-60 flex-1 text-[clamp(32px,4.4vw,60px)]">Settings</h1>
                    <p>
                        You are <b>{user?.name}</b>.{' '}
                        <Link href="/sign-out" method="post" as="button" className="font-bold underline">
                            Sign out
                        </Link>
                    </p>
                </div>
                <div className="grid items-start gap-x-12 gap-y-10 xl:grid-cols-2">
                    <Channels channels={channels} />
                    <Clock preferences={preferences} />
                    <Password />
                    <TwoFactor />
                    <Sessions sessions={sessions} />
                </div>
            </div>
        </AppLayout>
    );
}
