export function Logo() {
    return (
        <span className="heading flex items-center gap-2.5 text-[21px]">
            <svg width="36" height="25" viewBox="0 0 38 26" aria-hidden="true">
                <rect
                    x="1.5"
                    y="1.5"
                    width="35"
                    height="23"
                    rx="4"
                    className="fill-orange"
                    stroke="currentColor"
                    strokeWidth="3"
                />
                <circle cx="13" cy="13" r="4" fill="currentColor" />
                <circle cx="25" cy="13" r="4" fill="currentColor" />
            </svg>
            Respaldo
        </span>
    );
}
