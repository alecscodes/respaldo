import { Form, Link } from '@inertiajs/react';

import { CopyBox } from '@/components/copy-box';
import { Button } from '@/components/ui/button';
import { Field } from '@/components/ui/field';
import { GuestLayout } from '@/layouts/guest-layout';

export default function TwoFactor({ qrCode, secret }: { qrCode: string; secret: string }) {
    return (
        <GuestLayout title="Protect your account">
            <p>
                Open an authenticator app on your phone, such as Aegis, 2FAS or Google Authenticator, and scan this.
                From now on you need the app to sign in.
            </p>
            <div
                role="img"
                aria-label="QR code with the key that is written below"
                className="outline-block justify-self-center bg-white p-3 [&_svg]:size-48"
                dangerouslySetInnerHTML={{ __html: qrCode }}
            />
            <p>Cannot scan it? Type this key into the app:</p>
            <CopyBox text={secret} />
            <Form action="/two-factor" method="post" className="grid gap-4">
                {({ errors, processing }) => (
                    <>
                        <Field
                            label="Code from your app"
                            hint="6 digits. They change every 30 seconds."
                            name="code"
                            inputMode="numeric"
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
            <Link href="/sign-out" method="post" as="button" className="justify-self-start font-bold underline">
                Sign out
            </Link>
        </GuestLayout>
    );
}
