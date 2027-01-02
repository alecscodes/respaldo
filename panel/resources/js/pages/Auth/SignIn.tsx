import { Form } from '@inertiajs/react';

import { Button } from '@/components/ui/button';
import { Field } from '@/components/ui/field';
import { GuestLayout } from '@/layouts/guest-layout';

export default function SignIn() {
    return (
        <GuestLayout title="Sign in">
            <Form action="/sign-in" method="post" resetOnError={['password']} className="grid gap-4">
                {({ errors, processing }) => (
                    <>
                        <Field
                            label="Name"
                            name="name"
                            autoComplete="username"
                            autoCapitalize="none"
                            required
                            error={errors.name}
                        />
                        <Field
                            label="Password"
                            name="password"
                            type="password"
                            autoComplete="current-password"
                            required
                            error={errors.password}
                        />
                        <Button type="submit" variant="primary" disabled={processing}>
                            Sign in
                        </Button>
                    </>
                )}
            </Form>
            <p className="text-sm text-muted">
                Forgot your password, or lost your phone? The person who runs this server can let you in again.
            </p>
        </GuestLayout>
    );
}
