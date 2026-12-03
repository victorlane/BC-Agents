// A new LAContext for each master sign-off. The system owns the authentication dialog and the credential.
#import <Foundation/Foundation.h>
#import <LocalAuthentication/LocalAuthentication.h>

bool bca_confirm_device_owner(const char *reason) {
    @autoreleasepool {
        LAContext *context = [[LAContext alloc] init];
        context.touchIDAuthenticationAllowableReuseDuration = 0;
        NSString *message = [NSString stringWithUTF8String:reason];
        if (!message || ![context canEvaluatePolicy:LAPolicyDeviceOwnerAuthentication error:NULL]) return false;
        dispatch_semaphore_t done = dispatch_semaphore_create(0);
        __block BOOL approved = NO;
        [context evaluatePolicy:LAPolicyDeviceOwnerAuthentication localizedReason:message
                          reply:^(BOOL success, NSError * __unused error) {
            approved = success;
            dispatch_semaphore_signal(done);
        }];
        long result = dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 120 * NSEC_PER_SEC));
        [context invalidate];
        return result == 0 && approved;
    }
}
