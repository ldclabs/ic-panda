#!/usr/bin/env bash
set -euo pipefail

# Submit after the dmsg_commerce upgrade in proposal-688.sh has executed.
# Recheck the SNS governance generic function registry before submitting to confirm
# function ID 3048 is unused.
# Like proposals 643 and 655, this uses icp-cli to preserve the governance topic.
# Running this script submits the registration proposal immediately; use an identity
# authorized to make proposals for the neuron below.
icp canister call -n ic dwv6s-6aaaa-aaaaq-aacta-cai manage_neuron '(
  record {
    subaccount = blob "\84\5a\11\4e\6c\35\0d\a9\24\ea\9c\6b\21\cf\f5\04\e2\02\19\e8\3b\60\a6\2c\96\da\36\ad\41\0e\e0\dd";
    command = opt variant {
      MakeProposal = record {
        title = "Register set_stripe_config on dmsg_commerce";
        url = "https://github.com/ldclabs/ic-panda/blob/canisters-v3.4.1/src/dmsg_commerce/dmsg_commerce.did";
        summary = "Registers generic function 3048 to call set_stripe_config on dmsg_commerce (uwist-sqaaa-aaaaj-qsjyq-cai), with validate_set_stripe_config on the same canister validating and rendering future execution payloads. Topic: CriticalDappOperations.\n\nConfigure the Stripe environment, explicit test-mode acceptance, trusted verifier principals, and Stripe Price mappings to membership plans or storage products.\n\nThis proposal registers the callable function; a separate execution proposal supplies the configuration payload. It does not enable Stripe subscriptions or grant verifier authority by itself.";
        action = opt variant {
          AddGenericNervousSystemFunction = record {
            id = 3_048 : nat64;
            name = "set_stripe_config on dmsg_commerce";
            description = opt "Configure the Stripe environment, test-mode acceptance, trusted verifier principals and Stripe Price-to-plan or storage mappings.";
            function_type = opt variant {
              GenericNervousSystemFunction = record {
                topic = opt variant { CriticalDappOperations };
                validator_canister_id = opt principal "uwist-sqaaa-aaaaj-qsjyq-cai";
                target_canister_id = opt principal "uwist-sqaaa-aaaaj-qsjyq-cai";
                validator_method_name = opt "validate_set_stripe_config";
                target_method_name = opt "set_stripe_config";
              }
            };
          }
        };
      }
    };
  },
)'
