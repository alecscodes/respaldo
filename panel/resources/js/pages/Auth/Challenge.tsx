import { Form } from '@inertiajs/react';

import { Button } from '@/components/ui/button';
import { Field } from '@/components/ui/field';
import { GuestLayout } from '@/layouts/guest-layout';

export default function Challenge() {
    return (
        <GuestLayout title="Type your code">
            <Form action="/two-factor-challenge" method="post" resetOnError className="grid gap-4">
                {({ errors, processing }) => (
                    <>
                        <Field
                            label="Code from your app"
                            hint="No phone here? Type one of your recovery codes."
                            name="code"
                            autoComplete="one-time-code"
                            required
                            autoFocus
                            error={errors.code}
                        />
                        <Button type="submit" variant="primary" disabled={processing}>
                            Continue
                        </Button>
                    </>
                )}
            </Form>
        </GuestLayout>
    );
}
