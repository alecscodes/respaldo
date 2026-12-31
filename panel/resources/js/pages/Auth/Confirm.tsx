import { Form } from '@inertiajs/react';

import { Button } from '@/components/ui/button';
import { Field } from '@/components/ui/field';
import { AppLayout } from '@/layouts/app-layout';

export default function Confirm() {
    return (
        <AppLayout>
            <div className="grid max-w-[470px] gap-5">
                <h1 className="heading text-3xl">Is it you?</h1>
                <p>The next step needs your password and a code again.</p>
                <Form action="/confirm" method="post" errorBag="confirmation" resetOnError className="grid gap-4">
                    {({ errors, processing }) => (
                        <>
                            <Field
                                label="Password"
                                name="password"
                                type="password"
                                autoComplete="current-password"
                                required
                                error={errors.password}
                            />
                            <Field
                                label="Code from your app"
                                hint="Or one of your recovery codes."
                                name="code"
                                autoComplete="one-time-code"
                                required
                                error={errors.code}
                            />
                            <Button type="submit" variant="primary" disabled={processing}>
                                Continue
                            </Button>
                        </>
                    )}
                </Form>
            </div>
        </AppLayout>
    );
}
