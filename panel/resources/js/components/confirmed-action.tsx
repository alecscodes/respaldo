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

/** Asks for the password and a code first, if that was not done in the last 10 minutes. The server checks it again. */
export function ConfirmedAction({ title, button, method, action, saveAs, data = {}, onClose, children }: Props) {
    const { isConfirmed, errors } = usePage().props;
    const confirmation = useHttp({ password: '', code: '' });
    const [isRunning, setIsRunning] = useState(false);
    const [failure, setFailure] = useState<string>();

    const save = async (name: string) => {
        setIsRunning(true);
        setFailure(undefined);
        try {
            await saveText(action, name);
            onClose();
        } catch (error) {
            // With 423 the password was given too long ago, and the page asks for it after the reload.
            if ((error as Problem).status !== 423) setFailure((error as Problem).message);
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
        });
    };

    const submit = (event: SubmitEvent) => {
        event.preventDefault();
        if (isConfirmed) return run();
        const explain = (problem: string) => confirmation.setError('password', problem);
        void confirmation
            .post('/confirm', {
                onSuccess: run,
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
                {Object.values(errors).map((error) => (
                    <FieldError key={error}>{error}</FieldError>
                ))}
                <FieldError>{failure}</FieldError>
                {!isConfirmed && (
                    <>
                        <p className="border-t-2 border-soft pt-4">This needs your password and a code again.</p>
                        <Field
                            label="Password"
                            type="password"
                            autoComplete="current-password"
                            required
                            value={confirmation.data.password}
                            onChange={(event) => confirmation.setData('password', event.target.value)}
                            error={confirmation.errors.password}
                        />
                        <Field
                            label="Code from your app"
                            hint="Or one of your recovery codes."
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
