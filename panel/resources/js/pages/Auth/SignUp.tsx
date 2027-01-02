import { Form, usePage } from '@inertiajs/react';

import { Terms } from '@/components/terms';
import { Button } from '@/components/ui/button';
import { Field, FieldError } from '@/components/ui/field';
import { GuestLayout } from '@/layouts/guest-layout';

type Props = { needsCode: boolean; limitGb?: number | null };

export default function SignUp({ needsCode, limitGb }: Props) {
    const { url } = usePage(); // an invitation is a signed link, which the form has to send back whole

    return (
        <GuestLayout title={needsCode ? 'Set up Respaldo' : 'You are invited'}>
            <p>
                {needsCode
                    ? 'Make the first user, the administrator of this server.'
                    : 'Choose a name and a password. Then your shelf is ready.'}
                {limitGb ? ` You can use up to ${limitGb} GB.` : ''}
            </p>
            <Form action={url} method="post" className="grid gap-4">
                {({ errors, processing }) => (
                    <>
                        {needsCode && (
                            <Field
                                label="Code"
                                hint="It is in the log of the panel, on the server."
                                name="code"
                                autoComplete="off"
                                required
                                error={errors.code}
                            />
                        )}
                        <Field
                            label="Name"
                            hint="Small letters, digits and dashes, such as alex. It cannot be changed later."
                            name="name"
                            autoComplete="username"
                            autoCapitalize="none"
                            required
                            error={errors.name}
                        />
                        <Field
                            label="Password"
                            hint="At least 12 characters."
                            name="password"
                            type="password"
                            autoComplete="new-password"
                            minLength={12}
                            required
                            error={errors.password}
                        />
                        <Field
                            label="Password again"
                            name="password_confirmation"
                            type="password"
                            autoComplete="new-password"
                            required
                            error={errors.password_confirmation}
                        />
                        <input
                            type="hidden"
                            name="time_zone"
                            value={Intl.DateTimeFormat().resolvedOptions().timeZone}
                        />
                        <FieldError>{errors.time_zone}</FieldError>
                        <Terms error={errors.terms} />
                        <Button type="submit" variant="primary" disabled={processing}>
                            Continue
                        </Button>
                    </>
                )}
            </Form>
        </GuestLayout>
    );
}
