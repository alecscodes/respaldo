import { router, useHttp, usePage } from '@inertiajs/react';
import { type ReactNode, type SubmitEvent, useState } from 'react';

import { Button } from '@/components/ui/button';
import { Field, FieldError } from '@/components/ui/field';
import { SidePanel } from '@/components/ui/side-panel';
import { type Problem, saveText } from '@/lib/request';

type Props = {
    title: string;
    button: string;
    method: 'post' | 'put' | 'delete' | 'get';
    action: string;
    /** With a name, the browser saves the answer as a file. */
    saveAs?: string;
    data?: Record<string, number | string | string[] | undefined>;
    onClose: () => void;
    children: ReactNode;
};

/** So late before the end, or with a clock that is so wrong, the password is asked for again. */
const MARGIN_MS = 60_000;

/** Asks for the password and a code first, if that was not done in the last 10 minutes. The server checks it again. */
export function ConfirmedAction({ title, button, method, action, saveAs, data = {}, onClose, children }: Props) {
    const { confirmedUntil } = usePage().props;
    const isConfirmed = () => Date.parse(confirmedUntil ?? '') - MARGIN_MS > Date.now();
    const [isAsking, setIsAsking] = useState(!isConfirmed());
    const confirmation = useHttp({ password: '', code: '' });
    const [isRunning, setIsRunning] = useState(false);
    const [failures, setFailures] = useState<string[]>([]);

    const save = async (name: string) => {
        setIsRunning(true);
        setFailures([]);
        try {
            await saveText(action, name);
            onClose();
        } catch (error) {
            // With 423 the password was given too long ago.
            if ((error as Problem).status === 423) setIsAsking(true);
            else setFailures([(error as Problem).message]);
        }
        setIsRunning(false);
        router.reload();
    };

    const run = () => {
        if (saveAs !== undefined) return void save(saveAs);
        router.visit(action, {
            method,
            data,
            preserveScroll: true,
            preserveState: 'errors',
            onStart: () => setIsRunning(true),
            onFinish: () => setIsRunning(false),
            onSuccess: onClose,
            onError: (errors) => setFailures(Object.values(errors)),
        });
    };

    const submit = (event: SubmitEvent) => {
        event.preventDefault();
        if (!isAsking) {
            if (isConfirmed()) return run();
            return setIsAsking(true); // the panel was open for too long
        }
        const explain = (problem: string) => confirmation.setError('password', problem);
        void confirmation
            .post('/confirm', {
                onSuccess: () => {
                    setIsAsking(false);
                    run();
                },
                onHttpException: ({ status }) =>
                    explain(
                        status === 429 ? 'Too many tries. Wait a minute.' : 'This did not work. Load the page again.',
                    ),
                onNetworkError: () => explain('The panel cannot be reached.'),
            })
            .catch(() => {}); // explained above
    };

    return (
        <SidePanel title={title} onClose={onClose}>
            <form onSubmit={submit} className="grid gap-4">
                {children}
                {failures.map((failure) => (
                    <FieldError key={failure}>{failure}</FieldError>
                ))}
                {isAsking && (
                    <>
                        <p className="border-t-2 border-soft pt-4">This needs your password and a code again.</p>
                        <Field
                            label="Password"
                            type="password"
                            autoFocus
                            autoComplete="current-password"
                            required
                            value={confirmation.data.password}
                            onChange={(event) => confirmation.setData('password', event.target.value)}
                            error={confirmation.errors.password}
                        />
                        <Field
                            label="Code from your app"
                            hint="Each code works once: if you just used it, wait for the next. Or one of your recovery codes."
                            autoComplete="one-time-code"
                            required
                            value={confirmation.data.code}
                            onChange={(event) => confirmation.setData('code', event.target.value)}
                            error={confirmation.errors.code}
                        />
                    </>
                )}
                <Button type="submit" variant="primary" disabled={confirmation.processing || isRunning}>
                    {button}
                </Button>
            </form>
        </SidePanel>
    );
}
