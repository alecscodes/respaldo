import { Form } from '@inertiajs/react';

import { Button, LinkButton } from '@/components/ui/button';
import { AppLayout } from '@/layouts/app-layout';

export default function RecoveryCodes({ codes }: { codes: string[] | null }) {
    return (
        <AppLayout>
            <div className="grid max-w-[560px] gap-5">
                <h1 className="heading text-3xl">Your recovery codes</h1>
                <p>
                    Without your phone, each of these lets you in once. Print them or put them in your password manager,
                    and not on the phone itself.
                </p>
                <ul className="outline-block scheme-light grid gap-2 bg-yellow p-5 font-mono text-lg text-ink sm:grid-cols-2">
                    {codes?.map((code) => (
                        <li key={code}>{code}</li>
                    ))}
                </ul>
                <div className="flex flex-wrap gap-3">
                    <LinkButton variant="primary" href="/shelf">
                        I have saved them
                    </LinkButton>
                    <Form action="/settings/recovery-codes" method="post">
                        <Button type="submit" variant="quiet">
                            Make new codes
                        </Button>
                    </Form>
                </div>
            </div>
        </AppLayout>
    );
}
