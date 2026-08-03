import json
import urllib.error
import urllib.request
from time import sleep

url = "https://legend.lnbits.com/api/v1/wallet"  # your lnbits instance URL
api_key = "ABCDEFG"	# your lnbits wallet api key (not admin!)

bot_token = '123123123:12312jn3123123kjn123f'	# telegram bot token, create bot with @botfather
chat_id = '12312313123'	# your telegram chat id, contact a chat id bot to get it

min_balance = 1000	# minimum balance at which you want to get notified
refresh_interval = 5600		# refresh interval in which tha balances are fetched in seconds

# Neither urlopen call may block forever: a half-open connection would otherwise
# stall this single-threaded loop indefinitely, with no traceback and no further
# notifications — the same outcome as a crash, but harder to notice.
request_timeout = 30

# How many consecutive polls the low-balance warning is suppressed for after it
# fires, so an empty wallet does not send one message per refresh interval.
low_balance_repeat_after = 6


def get_wallet_balance():
    headers = {
        "X-Api-Key": api_key
    }
    req = urllib.request.Request(url, headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=request_timeout) as response:
            data = json.loads(response.read().decode())
            return data["balance"]
    # Not just URLError: a mid-response reset raises a bare OSError, a truncated
    # or non-JSON body raises JSONDecodeError, and an unexpected payload shape
    # raises KeyError. Each of those used to escape and kill the process.
    except (urllib.error.URLError, OSError, ValueError, KeyError) as exc:
        print(f"Balance check failed: {exc!r}")
        return -1

def send_telegram_message(token, chat_id, message):
    tg_url = f'https://api.telegram.org/bot{token}/sendMessage'
    payload = json.dumps({'chat_id': chat_id, 'text': message}).encode()
    req = urllib.request.Request(tg_url, data=payload, headers={'Content-Type': 'application/json'})
    # Unguarded, this propagated out of bot() and terminated the process at
    # exactly the moment it was trying to tell the operator something. The
    # realistic trigger is a misconfigured bot_token or chat_id, which only
    # produces its 401/400/404 on the first real notification — days after the
    # operator "successfully" started the bot.
    try:
        with urllib.request.urlopen(req, timeout=request_timeout):
            pass
        return True
    except (urllib.error.URLError, OSError) as exc:
        print(f"Telegram notification failed: {exc!r}")
        return False

def bot():
    previous_balance = None
    low_balance_cooldown = 0
    while True:
        try:
            balance = get_wallet_balance()
            if balance == -1:
                print("Balance check failed.")
                sleep(3600)
                continue

            balance = int(balance / 1000)
            # First poll: adopt the balance without reporting a withdrawal for
            # everything the wallet already held.
            difference = 0 if previous_balance is None else previous_balance - balance
            if difference > 0:
                # Include the remaining balance: without it the operator gets no
                # balance signal at all between refills.
                send_telegram_message(
                    bot_token,
                    chat_id,
                    f"{difference} Sats have been withdrawn! {balance} Sats left in the ATM.",
                )

            # Independent of the withdrawal check, not `elif`. Only withdrawals
            # reduce the balance, so the poll where it first crosses below
            # min_balance ALWAYS also reports a withdrawal — the refill warning
            # was therefore deferred by at least one refresh interval (93 minutes
            # with the defaults) and stayed deferred while withdrawals kept
            # landing, firing for the first time once the wallet had already
            # stopped paying out.
            if balance < min_balance:
                if low_balance_cooldown == 0:
                    if send_telegram_message(
                        bot_token,
                        chat_id,
                        f"Only {balance} Sats left in ATM, refill!",
                    ):
                        low_balance_cooldown = low_balance_repeat_after
                else:
                    low_balance_cooldown -= 1
            else:
                low_balance_cooldown = 0

            previous_balance = balance
        # Last-resort guard: the loop body must survive anything, because the
        # bot going quiet looks exactly like "nothing is happening at the ATM".
        except Exception as exc:  # noqa: BLE001
            print(f"Unexpected error in poll loop: {exc!r}")
        sleep(refresh_interval)

bot()
