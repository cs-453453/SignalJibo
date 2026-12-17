# SignalJibo development preview

This skill checks whether Signal Desktop's native provisioning cryptography can run on Jibo. Open it from Jibo's main menu. It runs a local cryptographic self-test and shows the result. Tap Check connection to verify the real Signal provisioning endpoint without linking an account. The experimental Link phone screen shows a real Signal linking QR. Account registration is under development and has not yet been verified with a real Signal account. Messages and calls are unavailable.

The Run programs permission starts the on-robot Signal component. If you choose to scan the experimental linking QR, the helper receives account credentials and stores private account data in its BEam Knowledge directory with restricted file permissions. Remove Jibo from Signal’s Linked Devices on your phone if you test linking.
